//! `builtin.filter`: a zero-delay-feedback state-variable filter (Zavalishin's TPT form) with
//! low-pass, high-pass, band-pass and notch outputs, input drive and an LFO on the cutoff.
//!
//! The resonance is the filter's Q: 0.707 is the flat Butterworth response (-3 dB at the
//! cutoff), higher values peak. The band-pass is normalized to unity gain at the cutoff. The
//! drive saturates the input with `tanh(g x) / g` (unity gain for small signals) faded in over
//! the first 3 dB so that turning it up from 0 does not jump. The LFO sweeps the cutoff
//! exponentially up to two octaves each way. Cutoff, resonance, drive and LFO depth glide (the
//! cutoff in the logarithm, so a sweep is even in pitch). Coefficients are recomputed per
//! sample only while something is moving.

use std::f64::consts::PI;

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{Lfo, Smooth, db_to_gain, sane_rate, sanitize};

/// The `Device::kind` of the filter.
pub const KIND: &str = "builtin.filter";

/// Parameter id: response, an index into [`Mode`] (low-pass, high-pass, band-pass, notch).
pub const PARAM_MODE: u32 = 0;
/// Parameter id: cutoff frequency in hertz.
pub const PARAM_CUTOFF: u32 = 1;
/// Parameter id: resonance as the filter's Q.
pub const PARAM_RESONANCE: u32 = 2;
/// Parameter id: input drive in decibels.
pub const PARAM_DRIVE: u32 = 3;
/// Parameter id: LFO rate in hertz.
pub const PARAM_LFO_RATE: u32 = 4;
/// Parameter id: LFO depth in percent (100 sweeps two octaves each way).
pub const PARAM_LFO_DEPTH: u32 = 5;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::choice(
        PARAM_MODE,
        "Mode",
        &["Lowpass", "Highpass", "Bandpass", "Notch"],
        0,
    )
    .group("Filter"),
    ParamDescriptor::log(PARAM_CUTOFF, "Cutoff", 20.0, 20_000.0, 1_000.0, Unit::Hertz)
        .group("Filter")
        .smoothed(20.0),
    ParamDescriptor::log(PARAM_RESONANCE, "Resonance", 0.3, 20.0, 0.707, Unit::None)
        .group("Filter")
        .smoothed(20.0),
    ParamDescriptor::linear(PARAM_DRIVE, "Drive", 0.0, 24.0, 0.0, Unit::Decibels)
        .group("Filter")
        .smoothed(20.0),
    ParamDescriptor::log(PARAM_LFO_RATE, "LFO rate", 0.05, 20.0, 1.0, Unit::Hertz).group("LFO"),
    ParamDescriptor::linear(PARAM_LFO_DEPTH, "LFO depth", 0.0, 100.0, 0.0, Unit::Percent)
        .group("LFO")
        .smoothed(20.0),
];

/// Static description and constructor of the filter.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Filter", false, PARAMS, || Box::new(Filter::new()));

/// The filter responses, in the order of the [`PARAM_MODE`] choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Passes below the cutoff.
    Lowpass,
    /// Passes above the cutoff.
    Highpass,
    /// Passes around the cutoff (unity gain at it).
    Bandpass,
    /// Rejects the cutoff.
    Notch,
}

impl Mode {
    const ALL: [Self; 4] = [Self::Lowpass, Self::Highpass, Self::Bandpass, Self::Notch];
}

/// Octaves the LFO moves the cutoff at full depth, each way.
const LFO_OCTAVES: f64 = 2.0;
/// Decibels of drive over which the saturation fades in.
const DRIVE_FADE_DB: f64 = 3.0;

#[derive(Debug, Clone, Copy)]
struct Coefs {
    k: f64,
    a1: f64,
    a2: f64,
    a3: f64,
}

impl Coefs {
    fn new(cutoff: f64, q: f64, sample_rate: f64) -> Self {
        let g = (PI * cutoff.min(sample_rate * 0.45) / sample_rate).tan();
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self {
            k,
            a1,
            a2,
            a3: g * a2,
        }
    }
}

/// The filter. Build it through [`INFO`] (or [`Filter::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Filter {
    sample_rate: f64,
    mode: Mode,
    /// Natural logarithm of the cutoff in hertz.
    log_cutoff: Smooth,
    q: Smooth,
    /// Drive as a linear gain.
    drive: Smooth,
    lfo_rate: f64,
    lfo_depth: Smooth,
    lfo: Lfo,
    coefs: Coefs,
    dirty: bool,
    /// The two integrator states per channel.
    state: [[f64; 2]; 2],
}

impl Filter {
    /// A filter with the default settings at 48 kHz.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            mode: Mode::Lowpass,
            log_cutoff: Smooth::new(1_000.0_f64.ln()),
            q: Smooth::new(0.707),
            drive: Smooth::new(1.0),
            lfo_rate: 1.0,
            lfo_depth: Smooth::new(0.0),
            lfo: Lfo::default(),
            coefs: Coefs::new(1_000.0, 0.707, 48_000.0),
            dirty: true,
            state: [[0.0; 2]; 2],
        }
    }
}

impl Default for Filter {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Filter {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        for smooth in [
            &mut self.log_cutoff,
            &mut self.q,
            &mut self.drive,
            &mut self.lfo_depth,
        ] {
            smooth.set_time(20.0, self.sample_rate);
        }
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_MODE => self.mode = Mode::ALL[value as usize],
            PARAM_CUTOFF => self.log_cutoff.set(value.ln()),
            PARAM_RESONANCE => self.q.set(value),
            PARAM_DRIVE => self.drive.set(db_to_gain(value)),
            PARAM_LFO_RATE => self.lfo_rate = value,
            PARAM_LFO_DEPTH => self.lfo_depth.set(value / 100.0),
            _ => {}
        }
        self.dirty = true;
    }

    fn reset(&mut self) {
        self.state = [[0.0; 2]; 2];
        self.lfo.reset();
        for smooth in [
            &mut self.log_cutoff,
            &mut self.q,
            &mut self.drive,
            &mut self.lfo_depth,
        ] {
            smooth.snap();
        }
        self.dirty = true;
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        let increment = self.lfo_rate / self.sample_rate;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let log_cutoff = self.log_cutoff.next();
            let q = self.q.next();
            let drive = self.drive.next();
            let depth = self.lfo_depth.next();
            let lfo = self.lfo.tick(increment).sine(0.0);
            let moving = !(self.log_cutoff.settled() && self.q.settled() && depth == 0.0);
            if moving || self.dirty {
                let cutoff =
                    (log_cutoff + LFO_OCTAVES * depth * lfo * std::f64::consts::LN_2).exp();
                self.coefs = Coefs::new(cutoff, q, self.sample_rate);
            }
            self.dirty = moving;

            let drive_db = 20.0 * drive.log10();
            let fade = (drive_db / DRIVE_FADE_DB).clamp(0.0, 1.0);
            for (c, sample) in [&mut *l, &mut *r].into_iter().enumerate() {
                let mut x = f64::from(*sample);
                if fade > 0.0 {
                    x += fade * ((x * drive).tanh() / drive - x);
                }
                let [ic1, ic2] = &mut self.state[c];
                let co = self.coefs;
                let v3 = x - *ic2;
                let v1 = co.a1 * *ic1 + co.a2 * v3;
                let v2 = *ic2 + co.a2 * *ic1 + co.a3 * v3;
                *ic1 = 2.0 * v1 - *ic1;
                *ic2 = 2.0 * v2 - *ic2;
                for state in [&mut *ic1, &mut *ic2] {
                    if !state.is_finite() || state.abs() < 1.0e-24 {
                        *state = 0.0;
                    }
                }
                let y = match self.mode {
                    Mode::Lowpass => v2,
                    Mode::Highpass => x - co.k * v1 - v2,
                    Mode::Bandpass => co.k * v1,
                    Mode::Notch => x - co.k * v1,
                };
                *sample = y as f32;
            }
        }
    }
}
