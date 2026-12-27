//! `builtin.sampler`: a multisample sampler, and the SFZ-subset reader that builds its programs.
//!
//! # What plays
//!
//! The sampler plays a [`Program`]: decoded [`SampleData`] buffers and the [`Zone`]s that map a
//! key range and a velocity range to one of them. A note-on starts every zone it falls into
//! (layers), after round robin: zones with a `seq_length` above 1 take turns, each zone counting
//! the note-ons that fell into both its key and its velocity range and playing on its
//! `seq_position` of the cycle. (Some players count by key alone; with round-robin sets that
//! share their velocity range, as they normally do, the two agree.) The counters start at zero
//! when a program is installed and on [`Device::reset`], so a render is deterministic. Velocity
//! layers are zones that split the velocity range. A silent zone (SFZ `end=0`) plays nothing
//! but still chokes.
//!
//! Each voice reads its sample from the zone's `offset` with 4-point Hermite interpolation
//! (exact at whole frames) at a rate that tracks the key (`pitch_keycenter`, `pitch_keytrack`),
//! the zone's `transpose` and `tune`, the device's `Tune` and `Fine` parameters, and the ratio of
//! the sample's rate to the device's (sample-rate conversion). There is no anti-aliasing filter,
//! so whenever a voice reads more than one source frame per output frame it can alias: playing
//! far above the recorded pitch, and playing a sample recorded at a higher rate than the
//! device's (a 96 kHz sample in a 48 kHz session) even at its recorded pitch, if the sample
//! holds content above the device's Nyquist frequency. The [`LoopMode`] decides the rest: play once
//! and release on note-off, one-shot (note-offs and the pedal ignored), or a forward loop that
//! repeats always or only while the note is held. While a loop repeats, the frames after the
//! loop end are read as the loop start's, so the interpolation is continuous across the join: a
//! loop cut at matching points does not click.
//!
//! The amplitude envelope is the ADSR of [`common`](super::common) (linear attack, exponential
//! decay and release, times to fall 60 dB). A zone's [`ZoneEnvelope`] sets any of its four
//! values; the device's envelope parameters fill in the ones a zone leaves unset. Zones read
//! from SFZ set all four (the file's `ampeg_*`, else the SFZ defaults, see
//! [`sfz::SFZ_ENVELOPE`]), so the parameters shape hand-built programs, not SFZ ones. Velocity scales the level by `(velocity / 127)²` at the
//! zone's full `amp_veltrack`. Zones also carry a level (`volume`) and a stereo position (`pan`).
//!
//! # Voices
//!
//! [`VOICES`] voices. A note-on takes a free voice, else the quietest releasing one, else the
//! oldest. A note-off releases every held voice on its key; with the sustain pedal (controller
//! 64, down from value 64) down, the release waits for the pedal to lift. A zone with a `group`
//! chokes, as its note starts, every older voice whose zone is `off_by` that group (hi-hats),
//! quickly or with the voice's own release (`off_mode`). A stolen voice, and the voices a program
//! swap cuts, hand their last output to a 2 ms decaying tail, so a cut does not click.
//!
//! Control rate: pitch, envelope timing and parameter glides update every [`CONTROL`] frames
//! counted from the last reset, so a render does not depend on how it is cut into blocks.
//!
//! # Installing a program
//!
//! Without a program the sampler is silent. A control thread builds the program and its
//! per-device state, and the audio thread swaps it in through [`Device::swap_program`]:
//!
//! ```
//! use std::sync::Arc;
//! use ow_dsp::Device;
//! use ow_dsp::instruments::sampler::{self, LoadedProgram, Program, SampleData, Zone};
//!
//! // Control thread: decode, build, box (all of it allocates).
//! let sample = Arc::new(SampleData::mono(vec![0.5; 4800], 48_000.0).unwrap());
//! let program = Arc::new(Program::new(vec![sample], vec![Zone::default()]).unwrap());
//! let loaded = LoadedProgram::boxed(program);
//!
//! // Audio thread, between two `process` calls: allocation-free, frees nothing.
//! let mut device = sampler::INFO.create(48_000.0, 512);
//! let old = device.swap_program(Some(loaded));
//!
//! // Back on the control thread: the previous program (here none) is dropped there.
//! drop(old);
//! ```
//!
//! A host sends the box to the audio thread over a ring and returns what `swap_program` hands
//! back over another, to be dropped on a control thread (the engine's pattern for old plans);
//! neither the swap nor the sampler's `process` or `reset` ever frees a program. Dropping the
//! device itself drops its program, so a device holding one is dropped on a control thread (as
//! the engine already does with retired plans).
//! Voices playing when a program is swapped stop (declicked as above), because their zones
//! belong to the old program; round robin starts over.
//!
//! The drum machine ([`drum`](super::drum)) reuses all of this: one program whose pads are
//! one-shot zones on one key each, with per-key level, pan, tune and choke groups from its pad
//! parameters on top.
//!
//! # SFZ
//!
//! [`sfz::parse`] reads SFZ text into regions (see that module for the supported opcodes) and
//! [`sfz::SfzMap::into_program`] turns them into a [`Program`] with a caller-supplied loader, so
//! file access and decoding stay outside this crate.

pub mod sfz;
mod voice;

pub(crate) use self::voice::Trim;
use self::voice::{Frame, Voice};
use super::common::{CONTROL, EnvCoefs, Slot, db_to_gain, pick_voice};
use crate::device::{
    Device, DeviceInfo, Event, EventKind, ParamBank, ParamDescriptor, StateError, Unit,
};

pub use crate::program::{
    CHOKE_RELEASE, LoadedProgram, LoopMode, OffMode, Program, ProgramError, SampleData, Zone,
    ZoneEnvelope,
};

/// The `Device::kind` of the sampler.
pub const KIND: &str = "builtin.sampler";

/// Simultaneous voices.
pub const VOICES: usize = 32;

/// Time constant, in seconds, of the tail that declicks a stolen or cut voice.
pub const DECLICK: f64 = 0.002;

/// Parameter id: amplitude envelope attack time in seconds.
pub const PARAM_ATTACK: u32 = 0;
/// Parameter id: amplitude envelope decay time in seconds.
pub const PARAM_DECAY: u32 = 1;
/// Parameter id: amplitude envelope sustain level, 0 to 1.
pub const PARAM_SUSTAIN: u32 = 2;
/// Parameter id: amplitude envelope release time in seconds.
pub const PARAM_RELEASE: u32 = 3;
/// Parameter id: tuning in semitones.
pub const PARAM_TUNE: u32 = 4;
/// Parameter id: fine tuning in cents.
pub const PARAM_FINE: u32 = 5;
/// Parameter id: output gain in decibels.
pub const PARAM_GAIN: u32 = 6;

pub(crate) const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::log(PARAM_ATTACK, "Attack", 0.001, 5.0, 0.001, Unit::Seconds)
        .group("Amp Envelope"),
    ParamDescriptor::log(PARAM_DECAY, "Decay", 0.001, 10.0, 1.0, Unit::Seconds)
        .group("Amp Envelope"),
    ParamDescriptor::linear(PARAM_SUSTAIN, "Sustain", 0.0, 1.0, 1.0, Unit::None)
        .group("Amp Envelope"),
    ParamDescriptor::log(PARAM_RELEASE, "Release", 0.001, 10.0, 0.2, Unit::Seconds)
        .group("Amp Envelope"),
    ParamDescriptor::linear(PARAM_TUNE, "Tune", -24.0, 24.0, 0.0, Unit::Semitones)
        .group("Pitch")
        .smoothed(5.0),
    ParamDescriptor::linear(PARAM_FINE, "Fine", -100.0, 100.0, 0.0, Unit::Cents)
        .group("Pitch")
        .smoothed(5.0),
    ParamDescriptor::linear(PARAM_GAIN, "Gain", -60.0, 6.0, 0.0, Unit::Decibels)
        .group("Output")
        .smoothed(10.0),
];

/// Static description and constructor of the sampler.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Sampler", true, PARAMS, || Box::new(Sampler::new())).with_programs();

/// The sampler. Build it through [`INFO`] (or [`Sampler::new`] and [`Device::prepare`]) and give
/// it a program with [`Device::swap_program`].
#[derive(Debug)]
pub struct Sampler {
    /// Per-key pad settings follow the drum machine's pad parameters.
    pads: bool,
    /// Per-key level, pan and tune (identity unless `pads`).
    trims: [Trim; 128],
    /// Per-key choke group, 0 for none (all 0 unless `pads`).
    chokes: [u8; 128],
    sample_rate: f32,
    bank: ParamBank,
    frame: Frame,
    /// A parameter changed since `frame` was computed.
    dirty: bool,
    /// Sustain pedal (controller 64) is down.
    pedal: bool,
    /// Frames since the last control update point, 0 to `CONTROL - 1`.
    tick: usize,
    voices: [Voice; VOICES],
    counter: u64,
    program: Option<Box<LoadedProgram>>,
    /// Declick tail per channel and its per-frame decay.
    tail: [f32; 2],
    tail_decay: f32,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    /// A sampler with default parameters and no program at 48 kHz; call [`Device::prepare`] for
    /// the real rate.
    pub fn new() -> Self {
        Self::with_params(PARAMS, false)
    }

    /// A sampler over `params` (which must include [`PARAMS`]' ids); with `pads` the drum
    /// machine's pad parameters set per-key level, pan, tune and choke groups.
    pub(crate) fn with_params(params: &'static [ParamDescriptor], pads: bool) -> Self {
        let bank = ParamBank::new(params);
        let mut sampler = Self {
            pads,
            trims: [Trim::IDENTITY; 128],
            chokes: [0; 128],
            sample_rate: 48_000.0,
            frame: compute_frame(&bank, 48_000.0),
            bank,
            dirty: false,
            pedal: false,
            tick: 0,
            voices: [Voice::idle(); VOICES],
            counter: 0,
            program: None,
            tail: [0.0; 2],
            tail_decay: 0.0,
        };
        sampler.prepare_rate(48_000.0);
        sampler
    }

    /// Number of voices currently producing sound.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    /// The installed program.
    pub fn program(&self) -> Option<&LoadedProgram> {
        self.program.as_deref()
    }

    fn prepare_rate(&mut self, sample_rate: f32) {
        self.sample_rate = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            sample_rate
        } else {
            48_000.0
        };
        self.tail_decay = (-1.0 / (DECLICK * f64::from(self.sample_rate))).exp() as f32;
        self.bank.prepare(self.sample_rate);
        self.reset();
    }

    fn refresh_frame(&mut self) {
        self.frame = compute_frame(&self.bank, f64::from(self.sample_rate));
        if self.pads {
            for pad in 0..super::drum::PADS {
                let key = usize::from(super::drum::pad_key(pad));
                let (trim, choke) = super::drum::pad_trim(&self.bank, pad);
                self.trims[key] = trim;
                self.chokes[key] = choke;
            }
        }
        self.dirty = false;
    }

    /// The choke group of `key`'s pad (0 for none; always 0 outside a drum machine).
    pub(crate) fn choke_group(&self, key: u8) -> u8 {
        self.chokes[usize::from(key.min(127))]
    }

    /// Hands voice `index`'s last output to the declick tail and frees it.
    fn cut(&mut self, index: usize) {
        let voice = &mut self.voices[index];
        if voice.active {
            self.tail[0] += voice.last[0];
            self.tail[1] += voice.last[1];
        }
        *voice = Voice::idle();
    }

    fn note_on(&mut self, key: u8, velocity: u8) {
        if self.program.is_none() {
            return;
        }
        if self.dirty {
            self.refresh_frame();
        }
        self.counter += 1;
        let age = self.counter;
        let group = self.choke_group(key);
        if group != 0
            && let Some(loaded) = self.program.as_ref()
            && loaded.program().zones_at(key, velocity).next().is_some()
        {
            // A pad in a choke group stops every older voice of its group, its own included
            // (an open hi-hat cut by the closed one, a retriggered hat cutting itself).
            let program = loaded.program();
            for voice in &mut self.voices {
                if voice.active && voice.age != age && self.chokes[usize::from(voice.key)] == group
                {
                    voice.choke(&program.zones()[voice.zone], &self.frame);
                }
            }
        }
        let zones = self
            .program
            .as_ref()
            .map_or(0, |p| p.program().zones().len());
        for index in 0..zones {
            let Some(loaded) = self.program.as_mut() else {
                return;
            };
            if !loaded.program().zones()[index].contains(key, velocity) || !loaded.take_turn(index)
            {
                continue;
            }
            let program = loaded.program();
            let zone = program.zones()[index];
            if zone.group != 0 {
                for voice in &mut self.voices {
                    let chokes = voice.active
                        && voice.age != age
                        && program.zones()[voice.zone].off_by == zone.group;
                    if chokes {
                        voice.choke(&program.zones()[voice.zone], &self.frame);
                    }
                }
            }
            if program.resolved(index).is_empty() {
                // A silent zone (SFZ `end=0`): it chokes, but starts nothing.
                continue;
            }
            let mut slots = [Slot {
                active: false,
                gate: false,
                level: 0.0,
                age: 0,
            }; VOICES];
            for (slot, voice) in slots.iter_mut().zip(&self.voices) {
                *slot = Slot {
                    active: voice.active,
                    gate: voice.gate && !voice.sustained,
                    level: voice.amp.level,
                    age: voice.age,
                };
            }
            let slot = pick_voice(&slots);
            self.cut(slot);
            let Some(loaded) = self.program.as_ref() else {
                return;
            };
            let program = loaded.program();
            let resolved = program.resolved(index);
            let sample = &program.samples()[zone.sample];
            self.voices[slot].start(
                index,
                &zone,
                resolved,
                sample,
                key,
                velocity,
                age,
                &self.frame,
                self.trims[usize::from(key.min(127))],
            );
        }
    }

    fn note_off(&mut self, key: u8) {
        for voice in &mut self.voices {
            if voice.active && voice.gate && voice.key == key && !voice.sustained {
                if self.pedal {
                    voice.sustained = true;
                } else {
                    voice.release();
                }
            }
        }
    }

    fn control_change(&mut self, controller: u8, value: u8) {
        if controller != 64 {
            return;
        }
        let down = value >= 64;
        if self.pedal && !down {
            for voice in self.voices.iter_mut().filter(|v| v.active && v.sustained) {
                voice.release();
            }
        }
        self.pedal = down;
    }

    fn apply(&mut self, event: &Event) {
        match event.kind {
            EventKind::NoteOn { key, velocity } => self.note_on(key, velocity),
            EventKind::NoteOff { key } => self.note_off(key),
            EventKind::ControlChange { controller, value } => {
                self.control_change(controller, value);
            }
        }
    }

    /// Adds the voices' output and the declick tail into `left` and `right` (equal lengths),
    /// then applies the gain.
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut done = 0;
        while done < left.len() {
            if self.tick == 0 {
                self.bank.advance(CONTROL);
                self.refresh_frame();
                if let Some(loaded) = &self.program {
                    let zones = loaded.program().zones();
                    for voice in self.voices.iter_mut().filter(|v| v.active) {
                        voice.trim = self.trims[usize::from(voice.key)];
                        voice.update_control(&zones[voice.zone], &self.frame);
                    }
                }
            }
            let n = (CONTROL - self.tick).min(left.len() - done);
            let (l, r) = (&mut left[done..done + n], &mut right[done..done + n]);
            if let Some(loaded) = &self.program {
                let program = loaded.program();
                for voice in self.voices.iter_mut().filter(|v| v.active) {
                    let zone = &program.zones()[voice.zone];
                    let sample = &program.samples()[zone.sample];
                    voice.render(sample, program.resolved(voice.zone), l, r);
                }
            }
            if self.tail != [0.0; 2] {
                for (sl, sr) in l.iter_mut().zip(r.iter_mut()) {
                    self.tail[0] *= self.tail_decay;
                    self.tail[1] *= self.tail_decay;
                    *sl += self.tail[0];
                    *sr += self.tail[1];
                }
                for tail in &mut self.tail {
                    // Flush to exact zero: no denormals, and the silent path is skipped again.
                    if tail.abs() < 1.0e-7 {
                        *tail = 0.0;
                    }
                }
            }
            let gain = self.frame.gain;
            for sample in l.iter_mut().chain(r.iter_mut()) {
                *sample *= gain;
            }
            self.tick = (self.tick + n) % CONTROL;
            done += n;
        }
    }
}

/// The values the voices use, from the bank's current (smoothed) parameters.
fn compute_frame(bank: &ParamBank, sample_rate: f64) -> Frame {
    let adsr = [
        bank.target(PARAM_ATTACK),
        bank.target(PARAM_DECAY),
        bank.target(PARAM_SUSTAIN),
        bank.target(PARAM_RELEASE),
    ];
    Frame {
        adsr,
        coefs: EnvCoefs::new(adsr[0], adsr[1], adsr[2], adsr[3], sample_rate),
        cents: bank.value(PARAM_TUNE) * 100.0 + bank.value(PARAM_FINE),
        gain: db_to_gain(bank.value(PARAM_GAIN)),
        sample_rate,
    }
}

impl Device for Sampler {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.prepare_rate(sample_rate);
    }

    fn set_param(&mut self, id: u32, value: f64) {
        if self.bank.set(id, value) {
            self.dirty = true;
        }
    }

    fn reset(&mut self) {
        self.voices = [Voice::idle(); VOICES];
        self.tail = [0.0; 2];
        self.tick = 0;
        self.pedal = false;
        if let Some(loaded) = self.program.as_mut() {
            loaded.reset_sequence();
        }
        self.bank.snap();
        self.refresh_frame();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], events: &[Event]) {
        let [left, right] = audio;
        let frames = left.len().min(right.len());
        left[..frames].fill(0.0);
        right[..frames].fill(0.0);
        let mut position = 0;
        let mut next = 0;
        while position < frames {
            while let Some(event) = events.get(next)
                && event.offset as usize <= position
            {
                self.apply(event);
                next += 1;
            }
            let end = events
                .get(next)
                .map_or(frames, |event| (event.offset as usize).min(frames));
            self.render(&mut left[position..end], &mut right[position..end]);
            position = end;
        }
    }

    fn save_state(&self) -> Vec<u8> {
        self.bank.save_state()
    }

    fn load_state(&mut self, data: &[u8]) -> Result<(), StateError> {
        self.bank.load_state(data)?;
        self.dirty = true;
        Ok(())
    }

    fn swap_program(&mut self, program: Option<Box<LoadedProgram>>) -> Option<Box<LoadedProgram>> {
        for index in 0..VOICES {
            self.cut(index);
        }
        let mut program = program;
        if let Some(loaded) = program.as_mut() {
            loaded.reset_sequence();
        }
        std::mem::replace(&mut self.program, program)
    }
}
