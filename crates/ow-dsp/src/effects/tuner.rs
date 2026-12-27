//! `builtin.tuner`: a chromatic tuner that passes its audio through (or mutes it, to tune
//! silently) and reports the pitch it hears.
//!
//! Pitch detection is YIN (de Cheveigné and Kawahara, 2002) on the mono sum `(L + R) / 2`. The
//! difference function `d(τ)` over a window of `W` frames is computed through an FFT
//! cross-correlation and prefix sums of the energy, so one analysis costs three FFTs whatever
//! the lag range. The cumulative-mean-normalised difference picks the first dip below
//! [`THRESHOLD`] (the period, not a multiple of it); the lag is then refined with a parabola
//! through the raw difference function around that dip. `W` and the largest lag cover one
//! period of [`MIN_HZ`]; the smallest lag is one period of [`MAX_HZ`]. An analysis runs every
//! half window (about 60 times a second). A window quieter than [`GATE_DB`], or one without a
//! clear dip, detects nothing.
//!
//! The mono sum is decimated by the largest whole factor that keeps the analysis rate at
//! [`MIN_ANALYSIS_RATE`] or above (the mean of each group of frames): rates below 88.2 kHz are
//! not decimated, 88.2 and 96 kHz are decimated by 2, 176.4 and 192 kHz by 4. The analysis
//! therefore runs at 44.1 to 88.2 kHz whatever the host rate: the FFT is 4096 points at 44.1 and
//! 48 kHz and at most 8192 (host rates from 65.5 to 88.2 kHz), so one analysis costs no more in
//! a 64-frame block at 192 kHz than at 48 kHz. Each instance analyses at its own point of the hop, so several tuners do
//! not compute in the same block, and while the host says nobody reads the readout
//! ([`Device::set_analysis`]) nothing is analysed.
//!
//! The note is the nearest equal-tempered note to the frequency for the reference pitch of A4
//! ([`PARAM_REFERENCE`]), the cents the distance from it. On sines from 40 Hz to 2 kHz the
//! frequency is within a cent.
//!
//! # Readout
//!
//! [`READOUT_WORDS`] words (`INFO.readout`):
//!
//! | word | meaning |
//! |------|---------|
//! | 0 | 1 when the last analysis detected a pitch, 0 when not |
//! | 1 | frequency in hertz (of the last detection; 0 before the first) |
//! | 2 | nearest MIDI note number (69 is A4) |
//! | 3 | cents from that note, -50 to 50 |
//! | 4 | clarity 0 to 1 (1 minus the normalised difference at the period) |
//! | 5 | level of the analysed window in dBFS (RMS), down to -120 |
//!
//! Everything is allocated in [`Device::prepare`]; processing and the readout are
//! allocation-free.

use crate::analysis::fft::{Fft, next_pow2};
use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{instance_phase, sane_rate, sanitize};

/// The `Device::kind` of the tuner.
pub const KIND: &str = "builtin.tuner";

/// Parameter id: the reference pitch of A4 in hertz.
pub const PARAM_REFERENCE: u32 = 0;
/// Parameter id: output, 0 passes the audio through, 1 mutes it.
pub const PARAM_OUTPUT: u32 = 1;

/// Words of the readout.
pub const READOUT_WORDS: usize = 6;
/// Lowest detectable frequency in hertz.
pub const MIN_HZ: f64 = 30.0;
/// Highest detectable frequency in hertz.
pub const MAX_HZ: f64 = 4_200.0;
/// The cumulative-mean-normalised difference below which a dip is a period.
pub const THRESHOLD: f64 = 0.1;
/// Windows quieter than this (RMS, dBFS) detect nothing.
pub const GATE_DB: f64 = -60.0;
/// The lowest rate the analysis runs at: input is decimated only by factors that keep it at
/// this rate or above.
pub const MIN_ANALYSIS_RATE: f64 = 44_100.0;
/// A dip that never goes below [`THRESHOLD`] still counts when it goes below this.
const FALLBACK: f64 = 0.35;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::linear(PARAM_REFERENCE, "A4", 415.0, 466.0, 440.0, Unit::Hertz),
    ParamDescriptor::choice(PARAM_OUTPUT, "Output", &["Pass", "Mute"], 0),
];

/// Static description and constructor of the tuner.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Tuner", false, PARAMS, || Box::new(Tuner::new()))
        .with_readout(READOUT_WORDS);

/// What one analysis found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pitch {
    /// Frequency in hertz.
    pub hz: f64,
    /// Clarity 0 to 1.
    pub clarity: f64,
}

/// The tuner. Build it through [`INFO`] (or [`Tuner::new`] and [`Device::prepare`]).
pub struct Tuner {
    /// The analysis rate: the host rate divided by `decimation`.
    sample_rate: f64,
    /// Host frames per analysed frame.
    decimation: usize,
    /// Sum and count of the frames of the group being decimated.
    group_sum: f32,
    group_len: usize,
    /// Where in the hop this instance analyses, 0 to 1.
    phase: f64,
    /// Whether anyone reads the readout.
    active: bool,
    reference: f64,
    mute: bool,
    /// Analysis window `W` and largest lag, in frames.
    window: usize,
    min_lag: usize,
    hop: usize,
    /// The last `2 * window` mono frames; `write` is the next slot.
    ring: Vec<f32>,
    write: usize,
    since: usize,
    fft: Option<Fft>,
    x: Vec<f64>,
    a_re: Vec<f64>,
    a_im: Vec<f64>,
    b_re: Vec<f64>,
    b_im: Vec<f64>,
    prefix: Vec<f64>,
    diff: Vec<f64>,
    readout: [f32; READOUT_WORDS],
}

impl std::fmt::Debug for Tuner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tuner")
            .field("sample_rate", &self.sample_rate)
            .field("reference", &self.reference)
            .field("readout", &self.readout)
            .finish_non_exhaustive()
    }
}

impl Tuner {
    /// A tuner for A4 = 440 Hz. Its buffers are empty (it detects nothing) until
    /// [`Device::prepare`] sizes them.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            decimation: 1,
            group_sum: 0.0,
            group_len: 0,
            phase: instance_phase(),
            active: true,
            reference: 440.0,
            mute: false,
            window: 0,
            min_lag: 2,
            hop: usize::MAX,
            ring: Vec::new(),
            write: 0,
            since: 0,
            fft: None,
            x: Vec::new(),
            a_re: Vec::new(),
            a_im: Vec::new(),
            b_re: Vec::new(),
            b_im: Vec::new(),
            prefix: Vec::new(),
            diff: Vec::new(),
            readout: [0.0, 0.0, 0.0, 0.0, 0.0, -120.0],
        }
    }

    fn clear(&mut self) {
        self.ring.fill(0.0);
        self.write = 0;
        self.since = if self.hop == usize::MAX {
            0
        } else {
            (self.phase * self.hop as f64) as usize % self.hop.max(1)
        };
        self.group_sum = 0.0;
        self.group_len = 0;
        self.readout = [0.0, 0.0, 0.0, 0.0, 0.0, -120.0];
    }

    /// Runs YIN over the ring (oldest frame first).
    fn detect(&mut self) -> (Option<Pitch>, f64) {
        let w = self.window;
        let len = 2 * w;
        let Some(fft) = &self.fft else {
            return (None, -120.0);
        };
        let m = self.a_re.len();
        for i in 0..len {
            self.x[i] = f64::from(self.ring[(self.write + i) % len]);
        }
        self.prefix[0] = 0.0;
        for i in 0..len {
            self.prefix[i + 1] = self.prefix[i] + self.x[i] * self.x[i];
        }
        let energy = self.prefix[w];
        let rms = (self.prefix[len] / len as f64).sqrt();
        let level = if rms > 0.0 {
            (20.0 * rms.log10()).max(-120.0)
        } else {
            -120.0
        };
        if level < GATE_DB {
            return (None, level);
        }
        // c(τ) = Σ_{j<W} x[j] x[j+τ], as the inverse transform of conj(A) B.
        self.a_re.fill(0.0);
        self.a_im.fill(0.0);
        self.b_re.fill(0.0);
        self.b_im.fill(0.0);
        self.a_re[..w].copy_from_slice(&self.x[..w]);
        self.b_re[..len].copy_from_slice(&self.x[..len]);
        fft.forward(&mut self.a_re, &mut self.a_im);
        fft.forward(&mut self.b_re, &mut self.b_im);
        for k in 0..m {
            let (ar, ai, br, bi) = (self.a_re[k], self.a_im[k], self.b_re[k], self.b_im[k]);
            // conj(A) B, conjugated again for the inverse-through-forward trick.
            self.a_re[k] = ar * br + ai * bi;
            self.a_im[k] = -(ar * bi - ai * br);
        }
        fft.forward(&mut self.a_re, &mut self.a_im);
        let scale = 1.0 / m as f64;
        // d(τ) and the cumulative-mean-normalised difference, τ = 1..=W.
        self.diff[0] = 0.0;
        for tau in 1..=w {
            let cross = self.a_re[tau] * scale;
            let shifted = self.prefix[tau + w] - self.prefix[tau];
            self.diff[tau] = (energy + shifted - 2.0 * cross).max(0.0);
        }
        let mut running = 0.0;
        let mut chosen = None;
        let mut best = (f64::INFINITY, 0);
        let mut tau = 1;
        while tau < w {
            running += self.diff[tau];
            let normalised = if running > 0.0 {
                self.diff[tau] * tau as f64 / running
            } else {
                1.0
            };
            if tau >= self.min_lag {
                if normalised < best.0 {
                    best = (normalised, tau);
                }
                if normalised < THRESHOLD {
                    // Walk down to the bottom of this dip.
                    let mut at = tau;
                    let mut value = normalised;
                    while at + 1 < w {
                        let next_running = running + self.diff[at + 1];
                        let next = self.diff[at + 1] * (at + 1) as f64 / next_running;
                        if next >= value {
                            break;
                        }
                        at += 1;
                        running = next_running;
                        value = next;
                    }
                    chosen = Some((at, value));
                    break;
                }
            }
            tau += 1;
        }
        let (lag, value) = match chosen {
            Some(found) => found,
            None if best.0 < FALLBACK && best.1 + 1 < w => (best.1, best.0),
            None => return (None, level),
        };
        // Parabola through the raw difference around the dip.
        let (l, c, r) = (self.diff[lag - 1], self.diff[lag], self.diff[lag + 1]);
        let curvature = l - 2.0 * c + r;
        let shift = if curvature > 0.0 {
            (0.5 * (l - r) / curvature).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let period = lag as f64 + shift;
        let hz = self.sample_rate / period;
        if !(MIN_HZ * 0.9..=MAX_HZ * 1.1).contains(&hz) {
            return (None, level);
        }
        (
            Some(Pitch {
                hz,
                clarity: (1.0 - value).clamp(0.0, 1.0),
            }),
            level,
        )
    }

    fn analyse(&mut self) {
        let (pitch, level) = self.detect();
        self.readout[5] = level as f32;
        match pitch {
            Some(pitch) => {
                let midi = 69.0 + 12.0 * (pitch.hz / self.reference).log2();
                let note = midi.round();
                self.readout[0] = 1.0;
                self.readout[1] = pitch.hz as f32;
                self.readout[2] = note as f32;
                self.readout[3] = ((midi - note) * 100.0) as f32;
                self.readout[4] = pitch.clarity as f32;
            }
            None => {
                self.readout[0] = 0.0;
                self.readout[4] = 0.0;
            }
        }
    }
}

impl Default for Tuner {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Tuner {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        let host = sane_rate(sample_rate);
        self.decimation = ((host / MIN_ANALYSIS_RATE).floor() as usize).clamp(1, 8);
        self.sample_rate = host / self.decimation as f64;
        let window = (self.sample_rate / MIN_HZ).ceil() as usize + 2;
        let len = 2 * window;
        let m = next_pow2(len);
        self.window = window;
        self.min_lag = ((self.sample_rate / MAX_HZ).floor() as usize).max(2);
        self.hop = window / 2;
        self.ring = vec![0.0; len];
        self.fft = Some(Fft::new(m));
        self.x = vec![0.0; len];
        self.a_re = vec![0.0; m];
        self.a_im = vec![0.0; m];
        self.b_re = vec![0.0; m];
        self.b_im = vec![0.0; m];
        self.prefix = vec![0.0; len + 1];
        self.diff = vec![0.0; window + 1];
        self.clear();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_REFERENCE => self.reference = value,
            _ => self.mute = value >= 0.5,
        }
    }

    fn reset(&mut self) {
        self.clear();
    }

    fn set_analysis(&mut self, active: bool) {
        if active != self.active {
            self.active = active;
            self.clear();
        }
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        if self.active && !self.ring.is_empty() {
            let len = self.ring.len();
            let [left, right] = audio;
            for (l, r) in left.iter().zip(right.iter()) {
                self.group_sum += 0.5 * (*l + *r);
                self.group_len += 1;
                if self.group_len < self.decimation {
                    continue;
                }
                self.ring[self.write] = self.group_sum / self.decimation as f32;
                self.group_sum = 0.0;
                self.group_len = 0;
                self.write = (self.write + 1) % len;
                self.since += 1;
                if self.since >= self.hop {
                    self.since = 0;
                    self.analyse();
                }
            }
        }
        if self.mute {
            audio[0].fill(0.0);
            audio[1].fill(0.0);
        }
    }

    fn readout(&self, out: &mut [f32]) {
        for (dst, src) in out.iter_mut().zip(&self.readout) {
            *dst = *src;
        }
    }
}
