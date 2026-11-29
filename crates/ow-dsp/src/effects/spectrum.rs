//! `builtin.spectrum`: a spectrum analyzer that passes its audio through unchanged, and the
//! [`Analyzer`] it shares with the EQ's analyzer.
//!
//! The analyzer takes the mono sum `(L + R) / 2`, keeps the latest frames in a preallocated
//! ring and, every half window (50 % overlap), runs a Hann-windowed FFT of 1024 to 8192 points
//! ([`PARAM_RESOLUTION`]). The magnitudes are folded into [`BANDS`] bands spaced evenly in log
//! frequency from 20 Hz to 20 kHz: a band at least one bin wide takes its loudest bin, and a band
//! narrower than one bin reads the spectrum at its centre, interpolated with a parabola through
//! the decibels of three bins centred on the louder of the two bins around the band centre (so
//! a tone peaks in its own band). Levels are dB relative to full scale,
//! scaled so a full-scale sine reads 0 dB in the band holding its frequency, and never below
//! [`FLOOR_DB`]. A level rises at once and falls with the release time constant
//! ([`PARAM_RELEASE`]), as a meter does.
//!
//! # Readout
//!
//! [`BANDS`] words (`INFO.readout`): word `k` is the level of band `k` in dBFS, from
//! [`FLOOR_DB`] up. Band `k` spans `band_edge(k)` to `band_edge(k + 1)` hertz and is drawn at
//! [`band_centre`]`(k)`. Bands above the Nyquist frequency read [`FLOOR_DB`].
//!
//! The audio passes through bit for bit (a sample that is not finite becomes silence, as for
//! every built-in effect). Everything is allocated in [`Analyzer::new`]; processing and the
//! readout are allocation-free. While the host says nobody reads the readout
//! ([`Device::set_analysis`]) nothing is analysed. Each instance runs its FFT at its own point
//! of the hop, so many analyzers do not all compute in the same block.

use crate::analysis::fft::{Fft, hann};
use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{instance_phase, sane_rate, sanitize};

/// The `Device::kind` of the spectrum analyzer.
pub const KIND: &str = "builtin.spectrum";

/// Parameter id: FFT size, an index into [`SIZES`].
pub const PARAM_RESOLUTION: u32 = 0;
/// Parameter id: release (fall) time constant of the displayed levels in seconds.
pub const PARAM_RELEASE: u32 = 1;

/// The FFT sizes [`PARAM_RESOLUTION`] selects.
pub const SIZES: [usize; 4] = [1024, 2048, 4096, 8192];

/// Bands of the readout.
pub const BANDS: usize = 64;
/// Lowest band edge in hertz.
pub const LOW_HZ: f64 = 20.0;
/// Highest band edge in hertz.
pub const HIGH_HZ: f64 = 20_000.0;
/// The lowest level a band reads, in dBFS (also the level of silence).
pub const FLOOR_DB: f32 = -120.0;

/// The lower edge of band `k` in hertz (`band_edge(BANDS)` is [`HIGH_HZ`]).
pub fn band_edge(k: usize) -> f64 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf(k as f64 / BANDS as f64)
}

/// The centre of band `k` in hertz (geometric mean of its edges).
pub fn band_centre(k: usize) -> f64 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf((k as f64 + 0.5) / BANDS as f64)
}

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::choice(
        PARAM_RESOLUTION,
        "Resolution",
        &["1024", "2048", "4096", "8192"],
        2,
    ),
    ParamDescriptor::log(PARAM_RELEASE, "Release", 0.01, 3.0, 0.3, Unit::Seconds),
];

/// Static description and constructor of the spectrum analyzer.
pub const INFO: DeviceInfo =
    DeviceInfo::new(
        KIND,
        "Spectrum",
        false,
        PARAMS,
        || Box::new(Spectrum::new()),
    )
    .with_readout(BANDS);

/// The windowed-FFT band analyzer. Build it on a control thread; [`push`](Self::push),
/// [`reset`](Self::reset) and [`levels`](Self::levels) are allocation-free.
pub struct Analyzer {
    sample_rate: f64,
    size_index: usize,
    release: f64,
    /// FFT plans and windows by `SIZES` index; `None` for a size this analyzer was not built
    /// for.
    plans: Vec<Option<(Fft, Vec<f64>)>>,
    /// The last frames (as many as the largest built size), `write` is the next slot.
    ring: Vec<f32>,
    write: usize,
    /// Frames pushed since the last analysis.
    since: usize,
    /// Where in the hop this instance analyses, 0 to 1, so many analyzers do not all run their
    /// FFT in the same block.
    phase: f64,
    re: Vec<f64>,
    im: Vec<f64>,
    levels: [f32; BANDS],
}

impl std::fmt::Debug for Analyzer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Analyzer")
            .field("sample_rate", &self.sample_rate)
            .field("size", &SIZES[self.size_index])
            .field("release", &self.release)
            .finish_non_exhaustive()
    }
}

impl Analyzer {
    /// An analyzer that can switch between every size of [`SIZES`], at 48 kHz with a
    /// 4096-point FFT and a 0.3 s release.
    pub fn new() -> Self {
        Self::with_sizes(&[0, 1, 2, 3], 2)
    }

    /// An analyzer fixed at `SIZES[index]` (only that plan is built; [`set_size`](Self::set_size)
    /// keeps it).
    pub fn fixed(index: usize) -> Self {
        let index = index.min(SIZES.len() - 1);
        Self::with_sizes(&[index], index)
    }

    fn with_sizes(indices: &[usize], start: usize) -> Self {
        let max = indices.iter().map(|&i| SIZES[i]).max().unwrap_or(SIZES[0]);
        let plans = (0..SIZES.len())
            .map(|i| {
                indices
                    .contains(&i)
                    .then(|| (Fft::new(SIZES[i]), hann(SIZES[i])))
            })
            .collect();
        let phase = instance_phase();
        let mut analyzer = Self {
            sample_rate: 48_000.0,
            size_index: start,
            release: 0.3,
            plans,
            ring: vec![0.0; max],
            write: 0,
            since: 0,
            phase,
            re: vec![0.0; max],
            im: vec![0.0; max],
            levels: [FLOOR_DB; BANDS],
        };
        analyzer.reset();
        analyzer
    }

    /// Sets the sample rate (frequencies of the bands) and forgets the history.
    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        self.sample_rate = sample_rate;
        self.reset();
    }

    /// Selects the FFT size `SIZES[index]` (clamped); a size the analyzer was not built for is
    /// ignored.
    pub fn set_size(&mut self, index: usize) {
        let index = index.min(SIZES.len() - 1);
        if self.plans[index].is_some() && index != self.size_index {
            self.size_index = index;
            self.since = self.start_offset();
        }
    }

    /// Sets the release time constant in seconds (0 or less falls at once).
    pub fn set_release(&mut self, seconds: f64) {
        self.release = seconds;
    }

    fn start_offset(&self) -> usize {
        let hop = SIZES[self.size_index] / 2;
        (self.phase * hop as f64) as usize % hop.max(1)
    }

    /// Silence: the history is cleared and every band reads [`FLOOR_DB`].
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.write = 0;
        self.since = self.start_offset();
        self.levels = [FLOOR_DB; BANDS];
    }

    /// The latest band levels in dBFS.
    pub fn levels(&self) -> &[f32; BANDS] {
        &self.levels
    }

    /// Feeds one block of stereo audio (non-finite samples count as silence).
    pub fn push(&mut self, left: &[f32], right: &[f32]) {
        let len = self.ring.len();
        let hop = SIZES[self.size_index] / 2;
        for (l, r) in left.iter().zip(right) {
            let finite = |s: f32| if s.is_finite() { s } else { 0.0 };
            self.ring[self.write] = 0.5 * (finite(*l) + finite(*r));
            self.write = (self.write + 1) % len;
            self.since += 1;
            if self.since >= hop {
                self.since = 0;
                self.analyse(hop);
            }
        }
    }

    /// One FFT of the latest window; `hop` frames passed since the previous one.
    fn analyse(&mut self, hop: usize) {
        let size = SIZES[self.size_index];
        let Some((plan, window)) = &self.plans[self.size_index] else {
            return;
        };
        let len = self.ring.len();
        let start = (self.write + len - size) % len;
        let mut window_sum = 0.0;
        for (i, w) in window.iter().enumerate() {
            self.re[i] = f64::from(self.ring[(start + i) % len]) * w;
            self.im[i] = 0.0;
            window_sum += w;
        }
        plan.forward(&mut self.re[..size], &mut self.im[..size]);
        let bin_hz = self.sample_rate / size as f64;
        let nyquist_bin = size / 2;
        let scale = 2.0 / window_sum;
        let (re, im) = (&self.re, &self.im);
        let magnitude = |bin: usize| -> f64 {
            let bin = bin.min(nyquist_bin);
            (re[bin] * re[bin] + im[bin] * im[bin]).sqrt() * scale
        };
        let db_of = |bin: usize| 20.0 * magnitude(bin).max(1.0e-12).log10();
        // The magnitude at a fractional bin: a parabola through the dB of three bins centred on
        // the louder of the two bins either side of `position` (a Hann main lobe is close to a
        // parabola there), so it peaks at a tone's true frequency.
        let interpolated = |position: f64| -> f64 {
            let below = (position.floor().max(0.0) as usize).min(nyquist_bin - 1);
            let louder = if db_of(below + 1) > db_of(below) {
                below + 1
            } else {
                below
            };
            let centre = louder.clamp(1, nyquist_bin - 1);
            let (a, b, c) = (db_of(centre - 1), db_of(centre), db_of(centre + 1));
            let x = (position - centre as f64).clamp(-1.0, 1.0);
            let db = b + 0.5 * x * (c - a) + 0.5 * x * x * (a - 2.0 * b + c);
            10.0_f64.powf(db.min(b.max(a).max(c) + 6.0) / 20.0)
        };
        let fall = if self.release > 0.0 {
            (-(hop as f64) / (self.release * self.sample_rate)).exp()
        } else {
            0.0
        };
        let nyquist = self.sample_rate / 2.0;
        for (k, level) in self.levels.iter_mut().enumerate() {
            let (low, high) = (band_edge(k), band_edge(k + 1).min(nyquist));
            let amplitude = if low >= nyquist {
                0.0
            } else if high - low < bin_hz {
                // Narrower than a bin: read the spectrum at the band's centre.
                interpolated(band_centre(k).min(nyquist) / bin_hz)
            } else {
                let first = (low / bin_hz).ceil() as usize;
                let last = (high / bin_hz).floor() as usize;
                if first <= last {
                    (first..=last).map(magnitude).fold(0.0, f64::max)
                } else {
                    interpolated(band_centre(k).min(nyquist) / bin_hz)
                }
            };
            let db = if amplitude > 0.0 {
                (20.0 * amplitude.log10()).max(f64::from(FLOOR_DB)) as f32
            } else {
                FLOOR_DB
            };
            *level = if db >= *level {
                db
            } else {
                (f64::from(db) + (f64::from(*level) - f64::from(db)) * fall) as f32
            };
        }
    }
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

/// The spectrum analyzer device. Build it through [`INFO`].
#[derive(Debug)]
pub struct Spectrum {
    analyzer: Analyzer,
    /// Whether anyone reads the readout ([`Device::set_analysis`]); while not, nothing is
    /// analysed.
    active: bool,
}

impl Spectrum {
    /// An analyzer at its defaults, 48 kHz.
    pub fn new() -> Self {
        Self {
            analyzer: Analyzer::new(),
            active: true,
        }
    }
}

impl Default for Spectrum {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Spectrum {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.analyzer.set_sample_rate(sane_rate(sample_rate));
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_RESOLUTION => self.analyzer.set_size(value as usize),
            _ => self.analyzer.set_release(value),
        }
    }

    fn reset(&mut self) {
        self.analyzer.reset();
    }

    fn set_analysis(&mut self, active: bool) {
        if active != self.active {
            self.active = active;
            self.analyzer.reset();
        }
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        if self.active {
            self.analyzer.push(audio[0], audio[1]);
        }
    }

    fn readout(&self, out: &mut [f32]) {
        for (dst, src) in out.iter_mut().zip(self.analyzer.levels()) {
            *dst = *src;
        }
    }
}
