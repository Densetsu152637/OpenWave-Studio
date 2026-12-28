//! `builtin.drum`: a 16-pad drum machine, and the step sequencer that patterns play through.
//!
//! # Pads
//!
//! The drum machine is the [sampler](super::sampler) with one program whose pads are zones:
//! pad `p` (0 to 15) answers key [`pad_key`]`(p)` (36 upwards, the General MIDI drum range, so
//! pad 1 is the kick on C1) and its sample plays one-shot by default. Its program is a
//! [`Program`](crate::program::Program) like the sampler's, built on a control thread and
//! installed with [`Device::swap_program`]; a pad can hold several zones (velocity layers,
//! round robin), they only have to sit on the pad's key.
//!
//! Each pad has its own level, pan, tune and choke group as device parameters
//! ([`pad_param`]), applied per key on top of the zones without rebuilding the program: level
//! and pan scale the voice's output, tune shifts its pitch, all of them updated at the
//! sampler's control rate (every [`CONTROL`](super::common::CONTROL) frames, counted from the
//! last reset, so renders stay block-size independent) and smoothed like the sampler's own
//! parameters, so a voice already sounding follows a move. Pan is a balance (the far channel
//! fades, the centre plays both at full level). A pad whose choke group is not "Off" stops,
//! as it starts, every older voice of the pads in the same group, its own included, with the
//! sampler's fast choke release (an open hi-hat cut by the closed one). The zones' own SFZ
//! `group`/`off_by` choking still applies on top.
//!
//! The rest (voices, stealing, declicking, envelopes, the sustain pedal, program swaps) is the
//! sampler's, unchanged; see its documentation.
//!
//! # Step sequencer
//!
//! [`sequencer`] turns a step grid into note hits: steps, per-step velocity, probability and
//! pitch, swing, and probability decisions that depend only on the grid's seed, the channel
//! and the step's position on the timeline, so a render is reproducible. The engine expands
//! pattern instances through it when it compiles a project; nothing of it runs on the audio
//! thread.

use super::sampler::{PARAMS as SAMPLER_PARAMS, Sampler, Trim};
use crate::device::{Device, DeviceInfo, Event, ParamBank, ParamDescriptor, StateError, Unit};
use crate::program::LoadedProgram;

/// The `Device::kind` of the drum machine.
pub const KIND: &str = "builtin.drum";

/// Pads.
pub const PADS: usize = 16;

/// The key of pad 0; pad `p` is `BASE_KEY + p`.
pub const BASE_KEY: u8 = 36;

/// First pad parameter id; pad `p`'s parameters are `PAD_PARAM_BASE + p * PAD_PARAM_STRIDE +`
/// one of [`PAD_LEVEL`], [`PAD_PAN`], [`PAD_TUNE`] or [`PAD_CHOKE`].
pub const PAD_PARAM_BASE: u32 = 100;
/// Parameter ids per pad.
pub const PAD_PARAM_STRIDE: u32 = 4;
/// Pad parameter: level in decibels, -60 to 6.
pub const PAD_LEVEL: u32 = 0;
/// Pad parameter: pan (balance), -1 (left) to 1 (right).
pub const PAD_PAN: u32 = 1;
/// Pad parameter: tune in semitones, -24 to 24.
pub const PAD_TUNE: u32 = 2;
/// Pad parameter: choke group, 0 (off) to 8.
pub const PAD_CHOKE: u32 = 3;

/// Choke group options of a pad.
pub const CHOKE_GROUPS: &[&str] = &["Off", "1", "2", "3", "4", "5", "6", "7", "8"];

/// The key pad `pad` (0 to 15) plays on.
pub const fn pad_key(pad: usize) -> u8 {
    BASE_KEY + pad as u8
}

/// The pad that `key` plays, if any.
pub fn key_pad(key: u8) -> Option<usize> {
    let pad = usize::from(key.checked_sub(BASE_KEY)?);
    (pad < PADS).then_some(pad)
}

/// The id of pad `pad`'s parameter `field` ([`PAD_LEVEL`], [`PAD_PAN`], [`PAD_TUNE`] or
/// [`PAD_CHOKE`]).
pub const fn pad_param(pad: usize, field: u32) -> u32 {
    PAD_PARAM_BASE + pad as u32 * PAD_PARAM_STRIDE + field
}

macro_rules! pad_params {
    ($($pad:literal => $group:literal),* $(,)?) => {
        [$(
            ParamDescriptor::linear(pad_param($pad, PAD_LEVEL), "Level", -60.0, 6.0, 0.0, Unit::Decibels)
                .group($group)
                .smoothed(10.0),
            ParamDescriptor::linear(pad_param($pad, PAD_PAN), "Pan", -1.0, 1.0, 0.0, Unit::None)
                .group($group)
                .smoothed(10.0),
            ParamDescriptor::linear(pad_param($pad, PAD_TUNE), "Tune", -24.0, 24.0, 0.0, Unit::Semitones)
                .group($group)
                .smoothed(5.0),
            ParamDescriptor::choice(pad_param($pad, PAD_CHOKE), "Choke", CHOKE_GROUPS, 0)
                .group($group),
        )*]
    };
}

const PAD_PARAMS: [ParamDescriptor; PADS * 4] = pad_params! {
    0 => "Pad 1", 1 => "Pad 2", 2 => "Pad 3", 3 => "Pad 4",
    4 => "Pad 5", 5 => "Pad 6", 6 => "Pad 7", 7 => "Pad 8",
    8 => "Pad 9", 9 => "Pad 10", 10 => "Pad 11", 11 => "Pad 12",
    12 => "Pad 13", 13 => "Pad 14", 14 => "Pad 15", 15 => "Pad 16",
};

const fn all_params() -> [ParamDescriptor; 7 + PADS * 4] {
    let mut out = [PAD_PARAMS[0]; 7 + PADS * 4];
    let mut i = 0;
    while i < 7 {
        out[i] = SAMPLER_PARAMS[i];
        i += 1;
    }
    let mut j = 0;
    while j < PADS * 4 {
        out[7 + j] = PAD_PARAMS[j];
        j += 1;
    }
    out
}

/// The sampler's parameters (envelope, tune, fine, gain; same ids) followed by the pads'.
static PARAMS: [ParamDescriptor; 7 + PADS * 4] = all_params();

/// Static description and constructor of the drum machine.
pub const INFO: DeviceInfo = DeviceInfo::new(KIND, "Drum Machine", true, &PARAMS, || {
    Box::new(DrumMachine::new())
})
.with_programs();

/// Pad `pad`'s trim (level and pan as gains, tune in cents) and choke group, from the current
/// (smoothed) parameter values.
pub(crate) fn pad_trim(bank: &ParamBank, pad: usize) -> (Trim, u8) {
    let level = 10.0_f64.powf(bank.value(pad_param(pad, PAD_LEVEL)) / 20.0);
    let pan = bank.value(pad_param(pad, PAD_PAN)).clamp(-1.0, 1.0);
    let gains = [
        ((1.0 - pan).min(1.0) * level) as f32,
        ((1.0 + pan).min(1.0) * level) as f32,
    ];
    let cents = bank.value(pad_param(pad, PAD_TUNE)) * 100.0;
    let choke = bank
        .target(pad_param(pad, PAD_CHOKE))
        .round()
        .clamp(0.0, 8.0) as u8;
    (Trim { gains, cents }, choke)
}

/// The drum machine. Build it through [`INFO`] and give it a program with
/// [`Device::swap_program`].
#[derive(Debug)]
pub struct DrumMachine {
    sampler: Sampler,
}

impl Default for DrumMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl DrumMachine {
    /// A drum machine with default parameters and no program at 48 kHz.
    pub fn new() -> Self {
        Self {
            sampler: Sampler::with_params(&PARAMS, true),
        }
    }

    /// Number of voices currently producing sound.
    pub fn active_voices(&self) -> usize {
        self.sampler.active_voices()
    }

    /// The installed program.
    pub fn program(&self) -> Option<&LoadedProgram> {
        self.sampler.program()
    }
}

impl Device for DrumMachine {
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.sampler.prepare(sample_rate, max_block);
    }

    fn set_param(&mut self, id: u32, value: f64) {
        self.sampler.set_param(id, value);
    }

    fn reset(&mut self) {
        self.sampler.reset();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], events: &[Event]) {
        self.sampler.process(audio, events);
    }

    fn save_state(&self) -> Vec<u8> {
        self.sampler.save_state()
    }

    fn load_state(&mut self, data: &[u8]) -> Result<(), StateError> {
        self.sampler.load_state(data)
    }

    fn swap_program(&mut self, program: Option<Box<LoadedProgram>>) -> Option<Box<LoadedProgram>> {
        self.sampler.swap_program(program)
    }
}

pub mod sequencer {
    //! Step grids to note hits, deterministically.
    //!
    //! A [`Grid`] is `steps` steps of `step_length` beats, looping every `length` beats (the
    //! pattern's length; steps that start at or past it never play). Each [`Channel`] plays one
    //! key and has one [`StepSpec`] per step. [`hits`] lays the grid out from a timeline
    //! position for a span of beats and returns the notes it plays:
    //!
    //! * **Swing** delays every second step (index 1, 3, 5, ...) by `swing` half steps: 0 is
    //!   straight, 0.5 a 62.5 % shuffle, 2/3 a triplet feel, 1 the hardest (75 %). A swung
    //!   step that would start at or past the loop's end does not play.
    //! * **Probability**: a step with probability `p` plays when [`chance`] of its seed,
    //!   channel and position is below `p` (always at 1, never at 0). The position is the
    //!   step's straight (unswung) start on the timeline in ticks of 1/960 beat, so the same
    //!   seed always makes the same decision at the same place, whatever span is rendered and
    //!   however the grid is laid out; instances at other positions vary.
    //! * **Pitch**: a step plays its channel's key moved by its pitch offset, kept within 0 to
    //!   127. **Velocity** is the step's, kept within 1 to 127.
    //! * A note lasts `gate` steps (a fraction, above 0 and at most 1), cut at the loop's end.
    //!
    //! Everything here allocates only into the output vector and is meant for a control
    //! thread.

    /// Ticks per beat of the positions [`chance`] hashes.
    pub const TICKS_PER_BEAT: f64 = 960.0;

    /// Most loops of the grid one call to [`hits`] lays out; a longer span stops there.
    pub const MAX_LOOPS: u64 = 1 << 20;

    /// The layout of a step grid.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Grid {
        /// Steps, at least 1.
        pub steps: usize,
        /// Length of a step in beats, above 0.
        pub step_length: f64,
        /// Loop length in beats (the pattern's length), above 0.
        pub length: f64,
        /// Swing, 0 to 1.
        pub swing: f64,
        /// Seed of the probability decisions.
        pub seed: u32,
    }

    /// One step of a channel.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct StepSpec {
        /// The step plays.
        pub on: bool,
        /// Velocity, 1 to 127.
        pub velocity: u8,
        /// Chance of playing, 0 to 1.
        pub probability: f64,
        /// Semitones from the channel's key.
        pub pitch: i8,
    }

    /// One row of the grid.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Channel<'a> {
        /// The key the channel plays.
        pub key: u8,
        /// Note length as a fraction of a step, above 0 and at most 1.
        pub gate: f64,
        /// A muted channel plays nothing.
        pub muted: bool,
        /// One entry per grid step; entries past the grid's step count are ignored.
        pub steps: &'a [StepSpec],
    }

    /// A note the grid plays.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Hit {
        /// Start on the timeline, in beats.
        pub beat: f64,
        /// Length in beats, above 0.
        pub length: f64,
        /// MIDI key.
        pub key: u8,
        /// Velocity, 1 to 127.
        pub velocity: u8,
        /// Index of the channel.
        pub channel: usize,
        /// Index of the step.
        pub step: usize,
    }

    /// Where step `index` starts in its loop, in beats from the loop's start, swing applied.
    pub fn step_offset(grid: &Grid, index: usize) -> f64 {
        let straight = index as f64 * grid.step_length;
        if index % 2 == 1 {
            straight + grid.swing.clamp(0.0, 1.0) * 0.5 * grid.step_length
        } else {
            straight
        }
    }

    /// A number from 0 (inclusive) to 1 (exclusive) that depends only on `seed`, `channel` and
    /// `tick` (a SplitMix64 hash).
    pub fn chance(seed: u32, channel: usize, tick: i64) -> f64 {
        let mut x = (u64::from(seed) << 32)
            ^ (channel as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (tick as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        (x >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// Whether a step of `probability` at `tick` of `channel` plays under `seed`.
    pub fn fires(seed: u32, channel: usize, tick: i64, probability: f64) -> bool {
        if probability >= 1.0 {
            return true;
        }
        if probability.is_nan() || probability <= 0.0 {
            return false;
        }
        chance(seed, channel, tick) < probability
    }

    /// The timeline tick of `beat`.
    pub fn tick(beat: f64) -> i64 {
        (beat * TICKS_PER_BEAT).round() as i64
    }

    /// Appends to `out` the hits of `channels` laid out on `grid` from the timeline beat
    /// `origin` (where the first loop starts) for `span` beats, in time order (channel order
    /// within a beat). A hit is kept when it starts before `origin + span`; its length is not
    /// cut at the span's end (the caller cuts at its clip's end).
    pub fn hits(grid: &Grid, channels: &[Channel<'_>], origin: f64, span: f64, out: &mut Vec<Hit>) {
        let valid = grid.steps > 0
            && grid.step_length.is_finite()
            && grid.step_length > 0.0
            && grid.length.is_finite()
            && grid.length > 0.0
            && origin.is_finite()
            && span.is_finite();
        if !valid || span <= 0.0 {
            return;
        }
        let first = out.len();
        let end = origin + span;
        let loops = (span / grid.length).ceil().clamp(1.0, MAX_LOOPS as f64) as u64;
        for iteration in 0..loops {
            let loop_start = origin + iteration as f64 * grid.length;
            if loop_start >= end {
                break;
            }
            let loop_end = loop_start + grid.length;
            for (c, channel) in channels.iter().enumerate() {
                if channel.muted {
                    continue;
                }
                let gate = if channel.gate.is_finite() {
                    channel.gate.clamp(1.0e-3, 1.0)
                } else {
                    0.5
                };
                for (index, step) in channel.steps.iter().take(grid.steps).enumerate() {
                    let straight = index as f64 * grid.step_length;
                    if !step.on || straight >= grid.length {
                        continue;
                    }
                    let beat = loop_start + step_offset(grid, index);
                    if beat >= loop_end || beat >= end {
                        continue;
                    }
                    if !fires(grid.seed, c, tick(loop_start + straight), step.probability) {
                        continue;
                    }
                    let length = (gate * grid.step_length).min(loop_end - beat);
                    let key = (i32::from(channel.key) + i32::from(step.pitch)).clamp(0, 127) as u8;
                    out.push(Hit {
                        beat,
                        length,
                        key,
                        velocity: step.velocity.clamp(1, 127),
                        channel: c,
                        step: index,
                    });
                }
            }
        }
        out[first..].sort_by(|a, b| a.beat.total_cmp(&b.beat).then(a.channel.cmp(&b.channel)));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::sequencer::{Channel, Grid, Hit, StepSpec, chance, fires, hits, step_offset, tick};
    use super::*;
    use crate::device::Event;
    use crate::program::{LoopMode, Program, SampleData, Zone};

    fn grid(swing: f64, seed: u32) -> Grid {
        Grid {
            steps: 16,
            step_length: 0.25,
            length: 4.0,
            swing,
            seed,
        }
    }

    fn row(probability: f64) -> Vec<StepSpec> {
        (0..16)
            .map(|i| StepSpec {
                on: true,
                velocity: 90 + i as u8,
                probability,
                pitch: 0,
            })
            .collect()
    }

    fn lay(grid: &Grid, steps: &[StepSpec], origin: f64, span: f64) -> Vec<Hit> {
        let mut out = Vec::new();
        hits(
            grid,
            &[Channel {
                key: 36,
                gate: 0.5,
                muted: false,
                steps,
            }],
            origin,
            span,
            &mut out,
        );
        out
    }

    #[test]
    fn drum_swing_delays_every_second_step_by_half_steps() {
        let straight = lay(&grid(0.0, 1), &row(1.0), 0.0, 4.0);
        assert_eq!(straight.len(), 16);
        for (i, hit) in straight.iter().enumerate() {
            assert_eq!(hit.beat, i as f64 * 0.25);
        }
        for swing in [0.5, 2.0 / 3.0, 1.0] {
            let swung = lay(&grid(swing, 1), &row(1.0), 8.0, 4.0);
            for (i, hit) in swung.iter().enumerate() {
                let expected = 8.0 + i as f64 * 0.25 + if i % 2 == 1 { swing * 0.125 } else { 0.0 };
                assert!((hit.beat - expected).abs() < 1e-12, "{swing} {i}");
            }
            // Laying it out again gives exactly the same hits.
            assert_eq!(swung, lay(&grid(swing, 1), &row(1.0), 8.0, 4.0));
        }
        // 2/3 swing puts the off-beat sixteenth on the triplet.
        let triplet = step_offset(&grid(2.0 / 3.0, 0), 1);
        assert!((triplet - 1.0 / 3.0).abs() < 1e-12, "{triplet}");
    }

    #[test]
    fn drum_probability_is_deterministic_for_a_fixed_seed_and_position() {
        let g = grid(0.5, 42);
        let steps = row(0.5);
        let a = lay(&g, &steps, 16.0, 64.0);
        let b = lay(&g, &steps, 16.0, 64.0);
        assert_eq!(a, b, "same seed, same positions, same hits");
        // About half the steps play over 16 loops (256 steps).
        assert!((96..=160).contains(&a.len()), "{}", a.len());
        // The decision belongs to the position: rendering a later part alone agrees.
        let tail = lay(&g, &steps, 48.0, 32.0);
        let from_whole: Vec<Hit> = a.iter().copied().filter(|h| h.beat >= 48.0).collect();
        assert_eq!(tail, from_whole);
        // Another seed decides differently, and other positions vary.
        let other = lay(&grid(0.5, 43), &steps, 16.0, 64.0);
        assert_ne!(a, other);
        let moved = lay(&g, &steps, 20.0, 64.0);
        let shifted: Vec<f64> = moved.iter().map(|h| h.beat - 4.0).collect();
        let original: Vec<f64> = a.iter().map(|h| h.beat).collect();
        assert_ne!(shifted, original);
        // Certain and impossible steps.
        assert_eq!(lay(&g, &row(1.0), 0.0, 4.0).len(), 16);
        assert!(lay(&g, &row(0.0), 0.0, 4.0).is_empty());
        assert!(!fires(1, 0, 0, f64::NAN));
        // The hash is a fixed function: its values never change between builds.
        assert_eq!(chance(7, 2, 960), 0.42784287638878127);
        assert!((0.0..1.0).contains(&chance(u32::MAX, usize::MAX, i64::MIN)));
        assert_eq!(tick(1.5), 1440);
    }

    #[test]
    fn drum_grid_loops_cuts_and_pitches_its_steps() {
        let mut steps = row(1.0);
        steps[1].pitch = 7;
        steps[2].pitch = -48;
        steps[3].on = false;
        // A 3-beat pattern of 16 sixteenths: steps 12 to 15 lie past its end and never play.
        let g = Grid {
            length: 3.0,
            ..grid(0.0, 0)
        };
        let out = lay(&g, &steps, 0.0, 6.0);
        assert_eq!(out.len(), 2 * 11);
        assert_eq!(
            out[11].beat, 3.0,
            "the second loop starts at the pattern length"
        );
        assert_eq!(out[1].key, 43);
        assert_eq!(out[2].key, 0, "pitch is kept within the MIDI range");
        assert!(out.iter().all(|h| (h.length - 0.125).abs() < 1e-12));
        // A full gate on a swung last step is cut at the loop's end.
        let swung = Grid {
            steps: 2,
            step_length: 1.0,
            length: 2.0,
            swing: 1.0,
            seed: 0,
        };
        let mut out = Vec::new();
        hits(
            &swung,
            &[Channel {
                key: 40,
                gate: 1.0,
                muted: false,
                steps: &row(1.0)[..2],
            }],
            0.0,
            2.0,
            &mut out,
        );
        assert_eq!(out[1].beat, 1.5);
        assert_eq!(out[1].length, 0.5);
        // Muted channels play nothing; the span end is exclusive.
        let mut muted = Vec::new();
        hits(
            &g,
            &[Channel {
                key: 36,
                gate: 0.5,
                muted: true,
                steps: &steps,
            }],
            0.0,
            6.0,
            &mut muted,
        );
        assert!(muted.is_empty());
        assert_eq!(lay(&grid(0.0, 0), &row(1.0), 0.0, 0.25).len(), 1);
    }

    fn pad_program() -> Box<LoadedProgram> {
        let dc = |v: f32| Arc::new(SampleData::mono(vec![v; 24_000], 48_000.0).unwrap());
        let zone = |sample: usize, pad: usize| Zone {
            sample,
            lokey: pad_key(pad),
            hikey: pad_key(pad),
            keycenter: pad_key(pad),
            keytrack: 0.0,
            amp_veltrack: 0.0,
            loop_mode: Some(LoopMode::OneShot),
            ..Zone::default()
        };
        let program = Program::new(
            vec![dc(0.5), dc(0.25), dc(0.125)],
            vec![zone(0, 0), zone(1, 2), zone(2, 3)],
        )
        .unwrap();
        LoadedProgram::boxed(Arc::new(program))
    }

    fn render(dev: &mut DrumMachine, events: &[Event], frames: usize) -> (Vec<f32>, Vec<f32>) {
        let mut l = vec![0.0; frames];
        let mut r = vec![0.0; frames];
        dev.process(&mut [&mut l, &mut r], events);
        (l, r)
    }

    fn drum() -> DrumMachine {
        let mut dev = DrumMachine::new();
        dev.prepare(48_000.0, 4096);
        drop(dev.swap_program(Some(pad_program())));
        dev
    }

    #[test]
    fn drum_pads_play_one_shots_on_their_keys_with_their_level_and_pan() {
        assert_eq!(crate::find(KIND).map(|i| i.kind), Some(KIND));
        const { assert!(INFO.instrument && INFO.programs) };
        assert_eq!(key_pad(36), Some(0));
        assert_eq!(key_pad(52), None);
        let mut dev = drum();
        // A note-off does not stop a one-shot pad.
        let (l, r) = render(
            &mut dev,
            &[Event::note_on(0, 36, 100), Event::note_off(10, 36)],
            2048,
        );
        assert!((l[2000] - 0.5).abs() < 1e-3 && (r[2000] - 0.5).abs() < 1e-3);
        // Pad level and pan act without a new program.
        let mut dev = drum();
        dev.set_param(pad_param(0, PAD_LEVEL), -6.0206);
        dev.set_param(pad_param(0, PAD_PAN), 1.0);
        let (l, r) = render(&mut dev, &[Event::note_on(0, 36, 100)], 2048);
        assert!(l[2000].abs() < 1e-4, "{}", l[2000]);
        assert!((r[2000] - 0.25).abs() < 1e-3, "{}", r[2000]);
        // An empty pad is silent.
        let mut dev = drum();
        let (l, _) = render(&mut dev, &[Event::note_on(0, 37, 100)], 512);
        assert!(l.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn drum_pad_tune_changes_the_pitch_without_a_new_program() {
        let sine: Vec<f32> = (0..48_000)
            .map(|i| (i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() as f32)
            .collect();
        let zone = Zone {
            lokey: 36,
            hikey: 36,
            keycenter: 36,
            keytrack: 0.0,
            loop_mode: Some(LoopMode::OneShot),
            ..Zone::default()
        };
        let program = Program::new(
            vec![Arc::new(SampleData::mono(sine, 48_000.0).unwrap())],
            vec![zone],
        )
        .unwrap();
        let crossings = |tune: f64| {
            let mut dev = DrumMachine::new();
            dev.prepare(48_000.0, 4096);
            dev.set_param(pad_param(0, PAD_TUNE), tune);
            drop(dev.swap_program(Some(LoadedProgram::boxed(Arc::new(
                Program::new(program.samples().to_vec(), program.zones().to_vec()).unwrap(),
            )))));
            let (l, _) = render(&mut dev, &[Event::note_on(0, 36, 127)], 24_000);
            l[2_400..21_600]
                .windows(2)
                .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
                .count() as f64
        };
        let base = crossings(0.0);
        let octave = crossings(12.0);
        assert!((octave / base - 2.0).abs() < 0.02, "{base} {octave}");
    }

    #[test]
    fn drum_choke_groups_cut_the_other_pads_of_the_group() {
        let mut dev = drum();
        dev.set_param(pad_param(2, PAD_CHOKE), 1.0);
        dev.set_param(pad_param(3, PAD_CHOKE), 1.0);
        // Pad 3 (open hat) rings, pad 4 (closed hat) chokes it; pad 1 is in no group.
        let (l, _) = render(
            &mut dev,
            &[
                Event::note_on(0, 36, 100),
                Event::note_on(0, 38, 100),
                Event::note_on(1000, 39, 100),
            ],
            4000,
        );
        assert!((l[900] - 0.75).abs() < 1e-3, "{}", l[900]);
        // After the fast choke release, pad 1 and the closed hat remain: 0.5 + 0.125.
        assert!((l[3900] - 0.625).abs() < 1e-3, "{}", l[3900]);
        // Without the group both hats ring on.
        let mut dev = drum();
        let (l, _) = render(
            &mut dev,
            &[Event::note_on(0, 38, 100), Event::note_on(1000, 39, 100)],
            4000,
        );
        assert!((l[3900] - 0.375).abs() < 1e-3, "{}", l[3900]);
        // A pad in a group retriggered cuts itself.
        let mut dev = drum();
        dev.set_param(pad_param(2, PAD_CHOKE), 3.0);
        let (l, _) = render(
            &mut dev,
            &[Event::note_on(0, 38, 100), Event::note_on(1000, 38, 100)],
            4000,
        );
        assert!((l[3900] - 0.25).abs() < 1e-3, "{}", l[3900]);
    }

    #[test]
    fn drum_renders_are_block_size_independent_and_state_round_trips() {
        let score = [
            Event::note_on(0, 36, 100),
            Event::note_on(300, 38, 90),
            Event::note_on(1700, 39, 70),
        ];
        let whole = {
            let mut dev = drum();
            dev.set_param(pad_param(0, PAD_LEVEL), -3.0);
            dev.set_param(pad_param(3, PAD_CHOKE), 2.0);
            dev.set_param(pad_param(2, PAD_CHOKE), 2.0);
            render(&mut dev, &score, 4096)
        };
        let mut dev = drum();
        dev.set_param(pad_param(0, PAD_LEVEL), -3.0);
        dev.set_param(pad_param(3, PAD_CHOKE), 2.0);
        dev.set_param(pad_param(2, PAD_CHOKE), 2.0);
        let state = dev.save_state();
        let mut pieces = (Vec::new(), Vec::new());
        let mut at = 0;
        for size in [7usize, 64, 333, 1000, 4096] {
            let end = (at + size).min(4096);
            let events: Vec<Event> = score
                .iter()
                .filter(|e| (at..end).contains(&(e.offset as usize)))
                .map(|e| Event {
                    offset: e.offset - at as u32,
                    ..*e
                })
                .collect();
            let (l, r) = render(&mut dev, &events, end - at);
            pieces.0.extend(l);
            pieces.1.extend(r);
            at = end;
            if at == 4096 {
                break;
            }
        }
        assert_eq!(pieces, whole);
        let mut restored = DrumMachine::new();
        restored.prepare(48_000.0, 4096);
        restored.load_state(&state).unwrap();
        assert_eq!(restored.save_state(), state);
    }
}
