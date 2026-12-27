//! `builtin.phaser`: a swept chain of first-order all-pass filters with feedback.
//!
//! Two to twelve all-pass stages share one corner frequency that an LFO sweeps exponentially
//! around the centre (`centre * 2^(2 * depth * lfo)`, clamped to 20 Hz and 45 % of the sample
//! rate). The chain's output is mixed with the input, which carves a notch for every pair of
//! stages, and fed back (signed) to the chain's input; an all-pass chain has unity gain, so any
//! feedback below 100 % is stable. The right channel's LFO is offset by up to half a cycle (the
//! stereo spread). With the mix at 0 the output is the input exactly (a sample that is not finite becomes silence).

use std::f64::consts::PI;

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{Lfo, Smooth, sane_rate, sanitize};

/// The `Device::kind` of the phaser.
pub const KIND: &str = "builtin.phaser";

/// Parameter id: LFO rate in hertz.
pub const PARAM_RATE: u32 = 0;
/// Parameter id: sweep depth in percent.
pub const PARAM_DEPTH: u32 = 1;
/// Parameter id: centre frequency of the sweep in hertz.
pub const PARAM_CENTER: u32 = 2;
/// Parameter id: number of all-pass stages, an index into [`STAGES`] names (2, 4, 6, 8, 12).
pub const PARAM_STAGES: u32 = 3;
/// Parameter id: feedback in percent, negative or positive.
pub const PARAM_FEEDBACK: u32 = 4;
/// Parameter id: stereo spread in percent (0 same LFO phase, 100 opposite).
pub const PARAM_SPREAD: u32 = 5;
/// Parameter id: dry/wet mix in percent.
pub const PARAM_MIX: u32 = 6;

/// The stage counts the [`PARAM_STAGES`] choice selects.
pub const STAGES: [usize; 5] = [2, 4, 6, 8, 12];

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::log(PARAM_RATE, "Rate", 0.02, 10.0, 0.4, Unit::Hertz).group("Modulation"),
    ParamDescriptor::linear(PARAM_DEPTH, "Depth", 0.0, 100.0, 70.0, Unit::Percent)
        .group("Modulation")
        .smoothed(30.0),
    ParamDescriptor::log(PARAM_CENTER, "Center", 100.0, 8_000.0, 800.0, Unit::Hertz)
        .group("Modulation")
        .smoothed(30.0),
    ParamDescriptor::choice(PARAM_STAGES, "Stages", &["2", "4", "6", "8", "12"], 1)
        .group("Modulation"),
    ParamDescriptor::linear(PARAM_FEEDBACK, "Feedback", -95.0, 95.0, 40.0, Unit::Percent)
        .group("Modulation")
        .smoothed(20.0),
    ParamDescriptor::linear(PARAM_SPREAD, "Spread", 0.0, 100.0, 100.0, Unit::Percent)
        .group("Stereo")
        .smoothed(30.0),
    ParamDescriptor::linear(PARAM_MIX, "Mix", 0.0, 100.0, 50.0, Unit::Percent)
        .group("Output")
        .smoothed(20.0),
];

/// Static description and constructor of the phaser.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Phaser", false, PARAMS, || Box::new(Phaser::new()));

/// Octaves the corner moves at full depth, each way.
const SWEEP_OCTAVES: f64 = 2.0;
const MAX_STAGES: usize = 12;

/// Zero for what is not finite or too small to hear: a tail that decays in the filters would
/// otherwise reach the output as subnormal samples.
fn audible(x: f64) -> f64 {
    if x.is_finite() && x.abs() >= 1.0e-20 {
        x
    } else {
        0.0
    }
}

/// The phaser. Build it through [`INFO`] (or [`Phaser::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Phaser {
    sample_rate: f64,
    rate: f64,
    stages: usize,
    depth: Smooth,
    center: Smooth,
    feedback: Smooth,
    spread: Smooth,
    mix: Smooth,
    lfo: Lfo,
    /// All-pass state per channel and stage.
    state: [[f64; MAX_STAGES]; 2],
    /// Last chain output per channel, for the feedback.
    last: [f64; 2],
}

impl Phaser {
    /// A phaser with the default settings at 48 kHz.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            rate: 0.4,
            stages: 4,
            depth: Smooth::new(0.7),
            center: Smooth::new(800.0),
            feedback: Smooth::new(0.4),
            spread: Smooth::new(1.0),
            mix: Smooth::new(0.5),
            lfo: Lfo::default(),
            state: [[0.0; MAX_STAGES]; 2],
            last: [0.0; 2],
        }
    }
}

impl Default for Phaser {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Phaser {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        for (smooth, ms) in [
            (&mut self.depth, 30.0),
            (&mut self.center, 30.0),
            (&mut self.feedback, 20.0),
            (&mut self.spread, 30.0),
            (&mut self.mix, 20.0),
        ] {
            smooth.set_time(ms, self.sample_rate);
        }
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_RATE => self.rate = value,
            PARAM_DEPTH => self.depth.set(value / 100.0),
            PARAM_CENTER => self.center.set(value),
            PARAM_STAGES => self.stages = STAGES[value as usize],
            PARAM_FEEDBACK => self.feedback.set(value / 100.0),
            PARAM_SPREAD => self.spread.set(value / 100.0),
            PARAM_MIX => self.mix.set(value / 100.0),
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.state = [[0.0; MAX_STAGES]; 2];
        self.last = [0.0; 2];
        self.lfo.reset();
        for smooth in [
            &mut self.depth,
            &mut self.center,
            &mut self.feedback,
            &mut self.spread,
            &mut self.mix,
        ] {
            smooth.snap();
        }
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        let increment = self.rate / self.sample_rate;
        let top = self.sample_rate * 0.45;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let phase = self.lfo.tick(increment);
            let depth = self.depth.next();
            let center = self.center.next();
            let feedback = self.feedback.next();
            let spread = self.spread.next();
            let wet = self.mix.next();
            let dry = 1.0 - wet;
            let inputs = [*l, *r];
            let mut outputs = [0.0_f32; 2];
            for (c, out) in outputs.iter_mut().enumerate() {
                let offset = if c == 1 { 0.5 * spread } else { 0.0 };
                let lfo = phase.sine(offset);
                let corner = (center * (SWEEP_OCTAVES * depth * lfo).exp2()).clamp(20.0, top);
                let t = (PI * corner / self.sample_rate).tan();
                let a = (t - 1.0) / (t + 1.0);
                let input = f64::from(inputs[c]);
                let mut x = input + feedback * self.last[c];
                for s in &mut self.state[c][..self.stages] {
                    let y = a * x + *s;
                    *s = audible(x - a * y);
                    x = y;
                }
                self.last[c] = audible(x);
                *out = (input * dry + x * wet) as f32;
            }
            *l = outputs[0];
            *r = outputs[1];
        }
    }
}
