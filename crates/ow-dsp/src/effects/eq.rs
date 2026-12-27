//! `builtin.eq`: an eight-band parametric equalizer with a spectrum analyzer.
//!
//! Every band has an on switch, a type ([`TYPES`]: low cut, low shelf, bell, high shelf, high
//! cut, notch), a frequency, a gain and a quality. Each band is one biquad from Robert
//! Bristow-Johnson's Audio EQ Cookbook, run in transposed direct form II with `f64`
//! coefficients and state so low frequencies stay accurate; bands run in order, band 1 first.
//! A bell reaches exactly its gain at its frequency; a shelf reaches half its gain (in decibels)
//! at its corner frequency and its full gain a few octaves beyond it; the cuts are 12 dB per
//! octave with the quality as resonance (0.707 is Butterworth, -3 dB at the corner); a notch
//! removes its frequency, the quality setting its width. The gain applies to the shelves and the
//! bell only. A band that is off, or a shelf or bell with no gain, is skipped. Parameters take
//! effect at once, with no smoothing, because the app applies edits by rebuilding the device
//! between blocks.
//!
//! # Compatibility with the three-band EQ
//!
//! Before stage 20b this device had three bands with ids 0 to 8 (low shelf, peak, high shelf:
//! frequency, gain and quality each). Those ids keep their ranges and defaults and are now the
//! frequency, gain and quality of bands 1 to 3, whose new type and on parameters default to
//! low shelf, bell and high shelf, on. Bands 4 to 8 default to off. The bands run the same
//! coefficients in the same order as before, so a project saved with the three-band EQ renders
//! as it did: the tests compare renders against fixtures written with the three-band code, to
//! within 1e-6 per sample (a whole-render fingerprint is compared and reported, not asserted,
//! because the maths library can differ by platform).
//!
//! # Analyzer and readout
//!
//! The analyzer ([`PARAM_ANALYZER`]) is a [`spectrum::Analyzer`] with a 4096-point FFT and a
//! 0.3 s release (only that FFT size is built), fed with the input (pre) or the output (post) of
//! the bands. The readout has [`spectrum::BANDS`] words laid out as `builtin.spectrum`'s: band
//! levels in dBFS on the same band frequencies; every word reads [`spectrum::FLOOR_DB`] while the
//! analyzer is off. While the host says nobody reads the readout ([`Device::set_analysis`]) the
//! analyzer does no work; the audio is the same either way.

use std::f64::consts::TAU;

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::spectrum::{self, Analyzer};

/// The `Device::kind` of the equalizer.
pub const KIND: &str = "builtin.eq";

/// Number of bands.
pub const BAND_COUNT: usize = 8;

/// The band types, in the order of each band's type choice.
pub const TYPES: &[&str] = &[
    "Low cut",
    "Low shelf",
    "Bell",
    "High shelf",
    "High cut",
    "Notch",
];

/// Parameter id: band 1 (low shelf by default) frequency in hertz.
pub const PARAM_LOW_FREQ: u32 = 0;
/// Parameter id: band 1 gain in decibels.
pub const PARAM_LOW_GAIN: u32 = 1;
/// Parameter id: band 1 quality.
pub const PARAM_LOW_Q: u32 = 2;
/// Parameter id: band 2 (bell by default) frequency in hertz.
pub const PARAM_MID_FREQ: u32 = 3;
/// Parameter id: band 2 gain in decibels.
pub const PARAM_MID_GAIN: u32 = 4;
/// Parameter id: band 2 quality.
pub const PARAM_MID_Q: u32 = 5;
/// Parameter id: band 3 (high shelf by default) frequency in hertz.
pub const PARAM_HIGH_FREQ: u32 = 6;
/// Parameter id: band 3 gain in decibels.
pub const PARAM_HIGH_GAIN: u32 = 7;
/// Parameter id: band 3 quality.
pub const PARAM_HIGH_Q: u32 = 8;
/// Parameter id: the analyzer, 0 off, 1 the input (pre), 2 the output (post).
pub const PARAM_ANALYZER: u32 = 40;

/// What each parameter of a band controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandParam {
    /// 0 off, 1 on.
    On,
    /// An index into [`TYPES`].
    Type,
    /// Frequency in hertz.
    Freq,
    /// Gain in decibels.
    Gain,
    /// Quality.
    Q,
}

/// The parameter id of `what` for the band with index `band` (0 to 7; the panel calls index 0
/// "Band 1"). Indices 0 to 2 keep the three-band ids 0 to 8 for frequency, gain and quality
/// (`3 * band` plus 0, 1, 2) and got type and on as `9 + 2 * band` and `10 + 2 * band` (ids 9
/// to 14). Indices 3 to 7 (bands 4 to 8) use `15 + 5 * (band - 3)` plus 0 on, 1 type,
/// 2 frequency, 3 gain, 4 quality (ids 15 to 39).
pub const fn param_id(band: usize, what: BandParam) -> u32 {
    let band = band as u32;
    if band < 3 {
        match what {
            BandParam::Freq => band * 3,
            BandParam::Gain => band * 3 + 1,
            BandParam::Q => band * 3 + 2,
            BandParam::Type => 9 + band * 2,
            BandParam::On => 10 + band * 2,
        }
    } else {
        let base = 15 + 5 * (band - 3);
        match what {
            BandParam::On => base,
            BandParam::Type => base + 1,
            BandParam::Freq => base + 2,
            BandParam::Gain => base + 3,
            BandParam::Q => base + 4,
        }
    }
}

/// The band and role of parameter `id`, if it is a band parameter.
pub fn band_of(id: u32) -> Option<(usize, BandParam)> {
    const ALL: [BandParam; 5] = [
        BandParam::On,
        BandParam::Type,
        BandParam::Freq,
        BandParam::Gain,
        BandParam::Q,
    ];
    (0..BAND_COUNT)
        .flat_map(|band| ALL.iter().map(move |what| (band, *what)))
        .find(|(band, what)| param_id(*band, *what) == id)
}

const GAIN_TYPES: &[u32] = &[1, 2, 3];

const NAMES: [[&str; 5]; BAND_COUNT] = [
    [
        "Band 1 On",
        "Band 1 Type",
        "Band 1 Freq",
        "Band 1 Gain",
        "Band 1 Q",
    ],
    [
        "Band 2 On",
        "Band 2 Type",
        "Band 2 Freq",
        "Band 2 Gain",
        "Band 2 Q",
    ],
    [
        "Band 3 On",
        "Band 3 Type",
        "Band 3 Freq",
        "Band 3 Gain",
        "Band 3 Q",
    ],
    [
        "Band 4 On",
        "Band 4 Type",
        "Band 4 Freq",
        "Band 4 Gain",
        "Band 4 Q",
    ],
    [
        "Band 5 On",
        "Band 5 Type",
        "Band 5 Freq",
        "Band 5 Gain",
        "Band 5 Q",
    ],
    [
        "Band 6 On",
        "Band 6 Type",
        "Band 6 Freq",
        "Band 6 Gain",
        "Band 6 Q",
    ],
    [
        "Band 7 On",
        "Band 7 Type",
        "Band 7 Freq",
        "Band 7 Gain",
        "Band 7 Q",
    ],
    [
        "Band 8 On",
        "Band 8 Type",
        "Band 8 Freq",
        "Band 8 Gain",
        "Band 8 Q",
    ],
];
const GROUPS: [&str; BAND_COUNT] = [
    "Band 1", "Band 2", "Band 3", "Band 4", "Band 5", "Band 6", "Band 7", "Band 8",
];
/// Per band: default on, type, frequency and quality, and the frequency range.
const DEFAULTS: [(bool, usize, f64, f64, f64, f64); BAND_COUNT] = [
    (true, 1, 100.0, 0.707, 20.0, 2_000.0),
    (true, 2, 1_000.0, 1.0, 100.0, 10_000.0),
    (true, 3, 8_000.0, 0.707, 1_000.0, 20_000.0),
    (false, 0, 30.0, 0.707, 20.0, 20_000.0),
    (false, 2, 300.0, 1.0, 20.0, 20_000.0),
    (false, 2, 2_500.0, 1.0, 20.0, 20_000.0),
    (false, 2, 5_000.0, 1.0, 20.0, 20_000.0),
    (false, 4, 18_000.0, 0.707, 20.0, 20_000.0),
];

const fn band_params(band: usize) -> [ParamDescriptor; 5] {
    let (on, kind, freq, q, low, high) = DEFAULTS[band];
    let names = NAMES[band];
    let group = GROUPS[band];
    let type_id = param_id(band, BandParam::Type);
    [
        ParamDescriptor::choice(
            param_id(band, BandParam::On),
            names[0],
            &["Off", "On"],
            on as usize,
        )
        .group(group),
        ParamDescriptor::choice(type_id, names[1], TYPES, kind).group(group),
        ParamDescriptor::log(
            param_id(band, BandParam::Freq),
            names[2],
            low,
            high,
            freq,
            Unit::Hertz,
        )
        .group(group),
        ParamDescriptor::linear(
            param_id(band, BandParam::Gain),
            names[3],
            -18.0,
            18.0,
            0.0,
            Unit::Decibels,
        )
        .group(group)
        .visible_when(type_id, GAIN_TYPES),
        ParamDescriptor::log(
            param_id(band, BandParam::Q),
            names[4],
            0.1,
            10.0,
            q,
            Unit::None,
        )
        .group(group),
    ]
}

const fn all_params() -> [ParamDescriptor; BAND_COUNT * 5 + 1] {
    let analyzer = ParamDescriptor::choice(PARAM_ANALYZER, "Analyzer", &["Off", "Pre", "Post"], 2)
        .group("Analyzer");
    let mut out = [analyzer; BAND_COUNT * 5 + 1];
    let mut band = 0;
    while band < BAND_COUNT {
        let params = band_params(band);
        let mut i = 0;
        while i < 5 {
            out[band * 5 + i] = params[i];
            i += 1;
        }
        band += 1;
    }
    out
}

const PARAM_LIST: [ParamDescriptor; BAND_COUNT * 5 + 1] = all_params();
const PARAMS: &[ParamDescriptor] = &PARAM_LIST;

/// Static description and constructor of the equalizer.
pub const INFO: DeviceInfo = DeviceInfo::new(KIND, "EQ", false, PARAMS, || Box::new(Eq::new()))
    .with_readout(spectrum::BANDS);

/// Gains closer to zero than this (in decibels) leave a shelf or bell out of the chain.
const FLAT_DB: f64 = 1.0e-3;

/// A band's response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// High-pass, 12 dB per octave.
    LowCut,
    /// Low shelf.
    LowShelf,
    /// Peaking bell.
    Bell,
    /// High shelf.
    HighShelf,
    /// Low-pass, 12 dB per octave.
    HighCut,
    /// Band-reject notch.
    Notch,
}

impl Shape {
    const ALL: [Self; 6] = [
        Self::LowCut,
        Self::LowShelf,
        Self::Bell,
        Self::HighShelf,
        Self::HighCut,
        Self::Notch,
    ];

    fn uses_gain(self) -> bool {
        matches!(self, Self::LowShelf | Self::Bell | Self::HighShelf)
    }
}

/// Normalized biquad coefficients (`a0` divided out).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coefs {
    /// Feed-forward 0.
    pub b0: f64,
    /// Feed-forward 1.
    pub b1: f64,
    /// Feed-forward 2.
    pub b2: f64,
    /// Feedback 1.
    pub a1: f64,
    /// Feedback 2.
    pub a2: f64,
}

impl Coefs {
    const UNITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// RBJ cookbook coefficients for `shape` (quality form of the shelves). The frequency is
    /// limited to 45 % of the sample rate.
    pub fn design(shape: Shape, sample_rate: f64, freq: f64, gain_db: f64, q: f64) -> Self {
        let freq = freq.min(sample_rate * 0.45);
        let w0 = TAU * freq / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let (b0, b1, b2, a0, a1, a2) = match shape {
            Shape::Bell => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            Shape::LowShelf => {
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + k),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - k),
                    (a + 1.0) + (a - 1.0) * cos + k,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - k,
                )
            }
            Shape::HighShelf => {
                let k = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + k),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - k),
                    (a + 1.0) - (a - 1.0) * cos + k,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - k,
                )
            }
            Shape::LowCut => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            Shape::HighCut => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            Shape::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
        };
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

/// One band: its settings, coefficients and the state of both channels.
#[derive(Debug, Clone, Copy)]
struct Band {
    on: bool,
    shape: Shape,
    freq: f64,
    gain_db: f64,
    q: f64,
    coefs: Coefs,
    active: bool,
    /// Transposed direct form II state, `[channel][z1, z2]`.
    state: [[f64; 2]; 2],
}

impl Band {
    fn new(band: usize) -> Self {
        let (on, kind, freq, q, _, _) = DEFAULTS[band];
        Self {
            on,
            shape: Shape::ALL[kind],
            freq,
            gain_db: 0.0,
            q,
            coefs: Coefs::UNITY,
            active: false,
            state: [[0.0; 2]; 2],
        }
    }

    fn update(&mut self, sample_rate: f64) {
        let was_active = self.active;
        self.active = self.on && (!self.shape.uses_gain() || self.gain_db.abs() > FLAT_DB);
        self.coefs = if self.active {
            Coefs::design(self.shape, sample_rate, self.freq, self.gain_db, self.q)
        } else {
            Coefs::UNITY
        };
        if !was_active {
            // A band coming in starts from silence, not from what it held when it went out.
            self.state = [[0.0; 2]; 2];
        }
    }

    fn run(&mut self, channel: usize, samples: &mut [f32]) {
        let c = self.coefs;
        let [mut z1, mut z2] = self.state[channel];
        for sample in samples {
            let x = f64::from(*sample);
            let y = c.b0 * x + z1;
            z1 = c.b1 * x - c.a1 * y + z2;
            z2 = c.b2 * x - c.a2 * y;
            *sample = y as f32;
        }
        // Flush values that would decay into denormals.
        let flush = |z: f64| if z.abs() < 1.0e-30 { 0.0 } else { z };
        self.state[channel] = [flush(z1), flush(z2)];
    }
}

/// The equalizer. Build it through [`INFO`] (or [`Eq::new`] and [`Device::prepare`]).
#[derive(Debug)]
pub struct Eq {
    sample_rate: f64,
    bands: [Band; BAND_COUNT],
    /// 0 off, 1 pre, 2 post.
    analyzer_mode: u8,
    /// Whether anyone reads the readout ([`Device::set_analysis`]).
    analysing: bool,
    analyzer: Analyzer,
}

impl Eq {
    /// A flat equalizer at 48 kHz.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            bands: std::array::from_fn(Band::new),
            analyzer_mode: 2,
            analyzer: Analyzer::fixed(2),
            analysing: true,
        }
    }

    fn update_all(&mut self) {
        let rate = self.sample_rate;
        for band in &mut self.bands {
            band.update(rate);
        }
    }
}

impl Default for Eq {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Eq {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = if sample_rate.is_finite() && sample_rate >= 8_000.0 {
            f64::from(sample_rate)
        } else {
            48_000.0
        };
        self.analyzer.set_sample_rate(self.sample_rate);
        self.update_all();
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        if id == PARAM_ANALYZER {
            self.analyzer_mode = value as u8;
            self.analyzer.reset();
            return;
        }
        let Some((index, what)) = band_of(id) else {
            return;
        };
        let band = &mut self.bands[index];
        match what {
            BandParam::On => band.on = value >= 0.5,
            BandParam::Type => band.shape = Shape::ALL[value as usize],
            BandParam::Freq => band.freq = value,
            BandParam::Gain => band.gain_db = value,
            BandParam::Q => band.q = value,
        }
        band.update(self.sample_rate);
    }

    fn reset(&mut self) {
        for band in &mut self.bands {
            band.state = [[0.0; 2]; 2];
        }
        self.analyzer.reset();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        if self.analysing && self.analyzer_mode == 1 {
            self.analyzer.push(audio[0], audio[1]);
        }
        for band in self.bands.iter_mut().filter(|b| b.active) {
            for (channel, samples) in audio.iter_mut().enumerate() {
                band.run(channel, samples);
            }
        }
        if self.analysing && self.analyzer_mode == 2 {
            self.analyzer.push(audio[0], audio[1]);
        }
    }

    fn set_analysis(&mut self, active: bool) {
        if active != self.analysing {
            self.analysing = active;
            self.analyzer.reset();
        }
    }

    fn readout(&self, out: &mut [f32]) {
        for (dst, src) in out.iter_mut().zip(self.analyzer.levels()) {
            *dst = if self.analyzer_mode == 0 {
                spectrum::FLOOR_DB
            } else {
                *src
            };
        }
    }
}
