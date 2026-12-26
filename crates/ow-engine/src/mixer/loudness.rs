//! A real-time loudness meter (ITU-R BS.1770-4, EBU R 128 momentary, short-term and integrated)
//! and the master node that runs it.
//!
//! The signal is K-weighted (the two filters of [`ow_media::analysis::k_weighting`]) and its mean
//! square summed over both channels per 100 ms segment. Momentary loudness is the mean of the
//! last 4 segments (400 ms), short-term of the last 30 (3 s); with fewer segments so far, the
//! mean of those there are. Integrated loudness gates the 400 ms blocks (one per segment, 75 %
//! overlap) twice: blocks below -70 LUFS are dropped, then blocks below the mean of the rest
//! minus 10 LU. Instead of keeping every block, the meter keeps a histogram of block loudness in
//! 0.1 LU bins from -70 to +10 LUFS (energy sum and count per bin), so it has a fixed size and
//! the relative gate is resolved to a bin edge (within 0.1 LU of the exact gate).
//!
//! Everything is preallocated when the meter is built; [`LoudnessMeter::process`] does not
//! allocate, lock or block.
//!
//! The live engine recompiles its plan on every edit, so the meter does not live in the node:
//! it lives in a [`LoudnessState`] that the compile context holds and hands to each new
//! [`LoudnessNode`]. The measurement therefore carries across plan swaps and restarts only when
//! playback starts.

use std::cell::UnsafeCell;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ow_ipc::TelemetryBank;

use crate::graph::{Node, ProcessContext};

/// Loudness of a mean-square energy: `-0.691 + 10 log10(energy)`.
const OFFSET: f64 = -0.691;
/// Absolute gate, LUFS.
const ABSOLUTE_GATE: f64 = -70.0;
/// Relative gate below the absolutely gated mean, LU.
const RELATIVE_GATE: f64 = -10.0;
/// Histogram range and resolution.
const HIST_LOW: f64 = -70.0;
const HIST_STEP: f64 = 0.1;
const BINS: usize = 800;
/// Segments in the momentary and short-term windows.
const MOMENTARY: usize = 4;
const SHORT_TERM: usize = 30;

fn lufs(energy: f64) -> f32 {
    if energy > 0.0 {
        (OFFSET + 10.0 * energy.log10()) as f32
    } else {
        f32::NEG_INFINITY
    }
}

/// One biquad section (transposed direct form II).
#[derive(Debug, Clone, Copy)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
}

impl Section {
    fn run(&self, state: &mut [f64; 2], x: f64) -> f64 {
        let y = self.b[0] * x + state[0];
        state[0] = self.b[1] * x - self.a[0] * y + state[1];
        state[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Momentary, short-term and integrated loudness of a stereo signal.
#[derive(Debug, Clone)]
pub struct LoudnessMeter {
    sample_rate: u32,
    filters: [Section; 2],
    /// Filter memory per channel and section.
    state: [[[f64; 2]; 2]; 2],
    segment_frames: usize,
    in_segment: usize,
    sums: [f64; 2],
    /// Energies of the latest segments, newest at `ring_pos - 1`.
    ring: [f64; SHORT_TERM],
    ring_pos: usize,
    ring_len: usize,
    hist_energy: Box<[f64; BINS]>,
    hist_count: Box<[u32; BINS]>,
    values: [f32; 3],
}

impl LoudnessMeter {
    /// A meter for `sample_rate`, reading silence (`-inf`) until the first segment completes.
    pub fn new(sample_rate: u32) -> Self {
        let mut meter = Self {
            sample_rate: 0,
            filters: [Section {
                b: [0.0; 3],
                a: [0.0; 2],
            }; 2],
            state: [[[0.0; 2]; 2]; 2],
            segment_frames: 1,
            in_segment: 0,
            sums: [0.0; 2],
            ring: [0.0; SHORT_TERM],
            ring_pos: 0,
            ring_len: 0,
            hist_energy: Box::new([0.0; BINS]),
            hist_count: Box::new([0; BINS]),
            values: [f32::NEG_INFINITY; 3],
        };
        meter.configure(sample_rate);
        meter
    }

    /// The rate the meter is set up for.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Sets the meter up for another sample rate and forgets everything measured. Does not
    /// allocate, so the audio thread may call it.
    pub fn configure(&mut self, sample_rate: u32) {
        let [shelf, high_pass] = ow_media::analysis::k_weighting(sample_rate);
        let section = |biquad: ow_media::analysis::Biquad| Section {
            b: biquad.b,
            a: biquad.a,
        };
        self.sample_rate = sample_rate;
        self.filters = [section(shelf), section(high_pass)];
        self.segment_frames = ((f64::from(sample_rate) / 10.0).round() as usize).max(1);
        self.state = [[[0.0; 2]; 2]; 2];
        self.in_segment = 0;
        self.sums = [0.0; 2];
        self.ring = [0.0; SHORT_TERM];
        self.ring_pos = 0;
        self.ring_len = 0;
        self.values = [f32::NEG_INFINITY; 3];
        self.reset_integrated();
    }

    /// Forgets the integrated measurement (a new playback pass); momentary and short-term keep
    /// running.
    pub fn reset_integrated(&mut self) {
        self.hist_energy.fill(0.0);
        self.hist_count.fill(0);
        self.values[2] = f32::NEG_INFINITY;
    }

    /// Feeds one block of stereo audio; `integrate` says whether its blocks count toward the
    /// integrated loudness.
    pub fn process(&mut self, left: &[f32], right: &[f32], integrate: bool) {
        for (l, r) in left.iter().zip(right) {
            for (channel, sample) in [*l, *r].into_iter().enumerate() {
                let x = if sample.is_finite() {
                    f64::from(sample)
                } else {
                    0.0
                };
                let shelved = self.filters[0].run(&mut self.state[channel][0], x);
                let y = self.filters[1].run(&mut self.state[channel][1], shelved);
                self.sums[channel] += y * y;
            }
            self.in_segment += 1;
            if self.in_segment == self.segment_frames {
                let energy = (self.sums[0] + self.sums[1]) / self.segment_frames as f64;
                self.sums = [0.0; 2];
                self.in_segment = 0;
                self.push_segment(energy, integrate);
            }
        }
        // Denormals in a decaying filter tail cost time and mean nothing.
        for channel in &mut self.state {
            for section in channel {
                for value in section {
                    if value.abs() < 1.0e-30 {
                        *value = 0.0;
                    }
                }
            }
        }
    }

    fn window(&self, size: usize) -> f64 {
        let count = size.min(self.ring_len);
        if count == 0 {
            return 0.0;
        }
        let sum: f64 = (1..=count)
            .map(|back| self.ring[(self.ring_pos + SHORT_TERM - back) % SHORT_TERM])
            .sum();
        sum / count as f64
    }

    fn push_segment(&mut self, energy: f64, integrate: bool) {
        self.ring[self.ring_pos] = energy;
        self.ring_pos = (self.ring_pos + 1) % SHORT_TERM;
        self.ring_len = (self.ring_len + 1).min(SHORT_TERM);
        let momentary = self.window(MOMENTARY);
        self.values[0] = lufs(momentary);
        self.values[1] = lufs(self.window(SHORT_TERM));
        if integrate && self.ring_len >= MOMENTARY {
            let level = f64::from(lufs(momentary));
            if level > ABSOLUTE_GATE {
                let bin = (((level - HIST_LOW) / HIST_STEP) as usize).min(BINS - 1);
                self.hist_energy[bin] += momentary;
                self.hist_count[bin] += 1;
            }
            self.values[2] = self.integrated();
        }
    }

    fn integrated(&self) -> f32 {
        let (energy, count) = self
            .hist_energy
            .iter()
            .zip(self.hist_count.iter())
            .fold((0.0, 0_u64), |(e, n), (be, bn)| {
                (e + be, n + u64::from(*bn))
            });
        if count == 0 {
            return f32::NEG_INFINITY;
        }
        let gate = f64::from(lufs(energy / count as f64)) + RELATIVE_GATE;
        // Bins whose lower edge reaches the relative gate.
        let first = (((gate - HIST_LOW) / HIST_STEP).ceil().max(0.0) as usize).min(BINS);
        let (energy, count) = self.hist_energy[first..]
            .iter()
            .zip(self.hist_count[first..].iter())
            .fold((0.0, 0_u64), |(e, n), (be, bn)| {
                (e + be, n + u64::from(*bn))
            });
        if count == 0 {
            f32::NEG_INFINITY
        } else {
            lufs(energy / count as f64)
        }
    }

    /// Momentary, short-term and integrated loudness in LUFS (`-inf` for silence or nothing
    /// measured yet).
    pub fn values(&self) -> [f32; 3] {
        self.values
    }
}

/// The master meter's state, shared by every [`LoudnessNode`] compiled with the same context so
/// a plan swap keeps the measurement.
///
/// Only the plan being played processes its nodes, so at most one node uses the meter at a time;
/// a flag taken with an atomic compare-and-swap (never a lock, never waited on) makes that
/// exclusive anyway: a node that finds it taken just passes audio through for that block.
pub struct LoudnessState {
    busy: AtomicBool,
    inner: UnsafeCell<Shared>,
}

struct Shared {
    meter: LoudnessMeter,
    was_playing: bool,
}

// SAFETY: `inner` is only reached through `with`, which holds `busy` for the whole access, so no
// two threads ever touch it at once. (`Send` is automatic: every field is `Send`.)
#[allow(unsafe_code)]
unsafe impl Sync for LoudnessState {}

/// Clears the flag when dropped, so a panic inside `with` cannot leave metering disabled.
struct Release<'a>(&'a AtomicBool);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl LoudnessState {
    /// A fresh state (48 kHz until a node with another rate first runs). Control thread.
    pub fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            inner: UnsafeCell::new(Shared {
                meter: LoudnessMeter::new(48_000),
                was_playing: false,
            }),
        }
    }

    /// Runs `body` with exclusive access; `None` when another node holds it right now.
    #[allow(unsafe_code)]
    fn with<R>(&self, body: impl FnOnce(&mut Shared) -> R) -> Option<R> {
        if self
            .busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        let _release = Release(&self.busy);
        // SAFETY: the flag was false and is now ours until `_release` drops; see the `Sync` impl.
        Some(body(unsafe { &mut *self.inner.get() }))
    }

    /// The current momentary, short-term and integrated loudness, for tests (`None` while a node
    /// holds the state). Taking the flag from another thread makes the audio thread skip metering
    /// that block, so the app reads loudness from the telemetry bank instead.
    #[cfg(test)]
    pub(crate) fn values(&self) -> Option<[f32; 3]> {
        self.with(|shared| shared.meter.values())
    }
}

impl Default for LoudnessState {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for LoudnessState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoudnessState").finish_non_exhaustive()
    }
}

/// A stereo pass-through that meters the loudness of what passes and publishes it to a
/// telemetry bank after every block. The integrated value restarts whenever the transport
/// starts playing (not when the plan is swapped), and only counts while it plays.
pub struct LoudnessNode {
    state: Arc<LoudnessState>,
    bank: Arc<TelemetryBank>,
    sample_rate: u32,
}

impl LoudnessNode {
    /// A node metering into `state` and publishing to `bank`.
    pub fn new(state: Arc<LoudnessState>, bank: Arc<TelemetryBank>) -> Self {
        Self {
            state,
            bank,
            sample_rate: 0,
        }
    }
}

impl Node for LoudnessNode {
    fn name(&self) -> &'static str {
        "loudness"
    }

    fn input_channels(&self) -> usize {
        2
    }

    fn output_channels(&self) -> usize {
        2
    }

    fn prepare(&mut self, sample_rate: u32, _max_block: usize) {
        // The shared meter may be in use by the plan still playing: it is reconfigured on the
        // audio thread by the first block that sees another rate.
        self.sample_rate = sample_rate;
    }

    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        for channel in 0..2 {
            ctx.outputs
                .channel_mut(channel)
                .copy_from_slice(ctx.inputs.channel(channel));
        }
        let rate = if self.sample_rate > 0 {
            self.sample_rate
        } else {
            ctx.sample_rate
        };
        let playing = ctx.transport.playing;
        let (left, right) = (ctx.inputs.channel(0), ctx.inputs.channel(1));
        let values = self.state.with(|shared| {
            if shared.meter.sample_rate() != rate {
                shared.meter.configure(rate);
            }
            if playing && !shared.was_playing {
                shared.meter.reset_integrated();
            }
            shared.was_playing = playing;
            shared.meter.process(left, right, playing);
            shared.meter.values()
        });
        if let Some(values) = values {
            self.bank.set_loudness(values);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sine(frames: usize, freq: f64, amp: f64) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                (amp * (std::f64::consts::TAU * freq * i as f64 / f64::from(RATE)).sin()) as f32
            })
            .collect()
    }

    /// A 997 Hz sine at -20 dBFS on both channels (EBU Tech 3341 case 1) measures -20 LUFS, and
    /// the live meter agrees with the offline analysis within 0.1 LU, in odd-sized blocks.
    #[test]
    fn mixer_loudness_meter_matches_the_reference_and_the_offline_analysis() {
        let amp = 10.0_f64.powf(-20.0 / 20.0);
        let signal = sine(RATE as usize * 6, 997.0, amp);
        let mut meter = LoudnessMeter::new(RATE);
        for block in signal.chunks(333) {
            meter.process(block, block, true);
        }
        let [momentary, short, integrated] = meter.values();
        for (name, value) in [
            ("momentary", momentary),
            ("short-term", short),
            ("integrated", integrated),
        ] {
            assert!((value + 20.0).abs() < 0.1, "{name}: {value}");
        }
        let interleaved: Vec<f32> = signal.iter().flat_map(|s| [*s, *s]).collect();
        let offline = ow_media::analysis::integrated_loudness(&interleaved, RATE).unwrap();
        assert!((f64::from(integrated) - offline).abs() < 0.1);
    }

    /// While another holder has the flag, the node passes audio through untouched and publishes
    /// nothing; once it is free the node meters again.
    #[test]
    fn mixer_loudness_node_skips_metering_while_the_state_is_held() {
        use crate::graph::{Graph, nodes::OscillatorNode};
        use crate::{OfflineRenderer, RenderPlan};
        let state = Arc::new(LoudnessState::new());
        let bank = Arc::new(TelemetryBank::new());
        let plan = |state: &Arc<LoudnessState>, bank: &Arc<TelemetryBank>| -> RenderPlan {
            let mut graph = Graph::new();
            let osc = graph.add_node(Box::new(OscillatorNode::new(997.0, 0.1)));
            let meter = graph.add_node(Box::new(LoudnessNode::new(
                Arc::clone(state),
                Arc::clone(bank),
            )));
            graph.connect(osc, 0, meter, 0).unwrap();
            graph.connect(osc, 0, meter, 1).unwrap();
            graph.set_master(meter).unwrap();
            graph.compile(RATE, 256).unwrap()
        };
        state.busy.store(true, Ordering::Release);
        let mut renderer = OfflineRenderer::new(plan(&state, &bank), 2);
        let out = renderer.render(9600, 256);
        let reference = sine(9600, 997.0, 0.1);
        for (frame, expected) in out.chunks(2).zip(&reference) {
            assert!((frame[0] - expected).abs() < 1e-6 && frame[0] == frame[1]);
        }
        assert_eq!(bank.loudness(), [f32::NEG_INFINITY; 3], "nothing published");
        assert_eq!(state.values(), None, "still held");
        state.busy.store(false, Ordering::Release);
        renderer.render(9600, 256);
        assert!(bank.loudness()[0].is_finite(), "metering resumed");
        assert!(state.values().is_some());
    }

    /// A panic inside the guarded section releases the flag.
    #[test]
    fn mixer_loudness_state_is_released_after_a_panic() {
        let state = LoudnessState::new();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            state.with(|_| panic!("inside"));
        }));
        assert!(caught.is_err());
        assert!(state.values().is_some(), "the flag was released");
    }

    /// EBU Tech 3341 case 3 style: -36 dBFS then -23 then -36; the relative gate drops the quiet
    /// parts, so the integrated value is about -23 LUFS.
    #[test]
    fn mixer_loudness_meter_gates_quiet_passages() {
        let quiet = 10.0_f64.powf(-36.0 / 20.0);
        let loud = 10.0_f64.powf(-23.0 / 20.0);
        let mut signal = sine(RATE as usize * 10, 1000.0, quiet);
        signal.extend(sine(RATE as usize * 60, 1000.0, loud));
        signal.extend(sine(RATE as usize * 10, 1000.0, quiet));
        let mut meter = LoudnessMeter::new(RATE);
        for block in signal.chunks(512) {
            meter.process(block, block, true);
        }
        let integrated = meter.values()[2];
        assert!((integrated + 23.0).abs() < 0.15, "{integrated}");
        // Silence reads -inf, and resetting forgets the integrated value.
        let mut meter = LoudnessMeter::new(RATE);
        meter.process(&[0.0; 9600], &[0.0; 9600], true);
        assert_eq!(meter.values()[0], f32::NEG_INFINITY);
        meter.process(&signal[..48_000], &signal[..48_000], true);
        assert!(meter.values()[2].is_finite());
        meter.reset_integrated();
        assert_eq!(meter.values()[2], f32::NEG_INFINITY);
        // Blocks that do not integrate leave it alone.
        meter.process(&signal[..48_000], &signal[..48_000], false);
        assert_eq!(meter.values()[2], f32::NEG_INFINITY);
        assert!(meter.values()[0].is_finite());
    }
}
