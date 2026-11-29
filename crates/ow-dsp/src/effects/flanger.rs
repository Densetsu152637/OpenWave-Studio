//! `builtin.flanger`: a short modulated delay with feedback.
//!
//! One delay line per channel, read at `delay * 2^(1.5 * depth * lfo)` frames (the sweep is
//! exponential, so it sounds even in pitch) and fed back with a signed feedback amount; negative
//! feedback gives the hollow, odd-harmonic flange. The right channel's sine LFO is offset by up
//! to half a cycle (the stereo spread). Depth, delay, feedback, spread and mix glide. With the
//! mix at 0 the output is the input exactly (a sample that is not finite becomes silence).

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{DelayLine, Lfo, Smooth, flush, sane_rate, sanitize};

/// The `Device::kind` of the flanger.
pub const KIND: &str = "builtin.flanger";

/// Parameter id: LFO rate in hertz.
pub const PARAM_RATE: u32 = 0;
/// Parameter id: sweep depth in percent.
pub const PARAM_DEPTH: u32 = 1;
/// Parameter id: centre delay in seconds.
pub const PARAM_DELAY: u32 = 2;
/// Parameter id: feedback in percent, negative or positive.
pub const PARAM_FEEDBACK: u32 = 3;
/// Parameter id: stereo spread in percent (0 same LFO phase, 100 opposite).
pub const PARAM_SPREAD: u32 = 4;
/// Parameter id: dry/wet mix in percent.
pub const PARAM_MIX: u32 = 5;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::log(PARAM_RATE, "Rate", 0.02, 10.0, 0.25, Unit::Hertz).group("Modulation"),
    ParamDescriptor::linear(PARAM_DEPTH, "Depth", 0.0, 100.0, 70.0, Unit::Percent)
        .group("Modulation")
        .smoothed(30.0),
    ParamDescriptor::log(PARAM_DELAY, "Delay", 0.0005, 0.01, 0.002, Unit::Seconds)
        .group("Modulation")
        .smoothed(30.0),
    ParamDescriptor::linear(PARAM_FEEDBACK, "Feedback", -95.0, 95.0, 50.0, Unit::Percent)
        .group("Modulation")
        .smoothed(20.0),
    ParamDescriptor::linear(PARAM_SPREAD, "Spread", 0.0, 100.0, 100.0, Unit::Percent)
        .group("Stereo")
        .smoothed(30.0),
    ParamDescriptor::linear(PARAM_MIX, "Mix", 0.0, 100.0, 50.0, Unit::Percent)
        .group("Output")
        .smoothed(20.0),
];

/// Static description and constructor of the flanger.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Flanger", false, PARAMS, || Box::new(Flanger::new()));

/// Octaves the delay moves at full depth, each way.
const SWEEP_OCTAVES: f64 = 1.5;
/// Longest delay in seconds: the top delay at the top of the sweep.
const MAX_SECONDS: f64 = 0.01 * 2.828_427_2;

/// The flanger. Build it through [`INFO`] (or [`Flanger::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Flanger {
    sample_rate: f64,
    rate: f64,
    depth: Smooth,
    delay: Smooth,
    feedback: Smooth,
    spread: Smooth,
    mix: Smooth,
    lfo: Lfo,
    lines: [DelayLine; 2],
}

impl Flanger {
    /// A flanger with the default settings at 48 kHz.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            rate: 0.25,
            depth: Smooth::new(0.7),
            delay: Smooth::new(0.002),
            feedback: Smooth::new(0.5),
            spread: Smooth::new(1.0),
            mix: Smooth::new(0.5),
            lfo: Lfo::default(),
            lines: [DelayLine::default(), DelayLine::default()],
        }
    }
}

impl Default for Flanger {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Flanger {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        let max = (MAX_SECONDS * self.sample_rate).ceil() as usize + 2;
        self.lines = [DelayLine::new(max), DelayLine::new(max)];
        for (smooth, ms) in [
            (&mut self.depth, 30.0),
            (&mut self.delay, 30.0),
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
            PARAM_DELAY => self.delay.set(value),
            PARAM_FEEDBACK => self.feedback.set(value / 100.0),
            PARAM_SPREAD => self.spread.set(value / 100.0),
            PARAM_MIX => self.mix.set(value / 100.0),
            _ => {}
        }
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        self.lfo.reset();
        for smooth in [
            &mut self.depth,
            &mut self.delay,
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
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let phase = self.lfo.tick(increment);
            let depth = self.depth.next();
            let centre = self.delay.next() * self.sample_rate;
            let feedback = self.feedback.next() as f32;
            let spread = self.spread.next();
            let wet = self.mix.next() as f32;
            let dry = 1.0 - wet;
            let inputs = [*l, *r];
            let mut outputs = [0.0_f32; 2];
            for (c, out) in outputs.iter_mut().enumerate() {
                let offset = if c == 1 { 0.5 * spread } else { 0.0 };
                let lfo = phase.sine(offset);
                let delay = centre * (SWEEP_OCTAVES * depth * lfo).exp2();
                let delayed = self.lines[c].read(delay);
                self.lines[c].push(flush(inputs[c] + feedback * delayed));
                *out = inputs[c] * dry + delayed * wet;
            }
            *l = outputs[0];
            *r = outputs[1];
        }
    }
}
