//! `builtin.chorus`: three modulated delay voices per channel.
//!
//! Each channel runs its own three taps into one delay line. The taps share a sine LFO, spaced
//! a third of a cycle apart, and sit at `delay * (1 + depth / 2 * lfo)` frames; the right
//! channel's LFO is offset by up to half a cycle (the stereo spread). The wet signal is the
//! average of the taps. Delay, depth, spread and mix glide, so turning them never clicks. With
//! the mix at 0 the output is the input exactly (a sample that is not finite becomes silence).

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{DelayLine, Lfo, Smooth, flush, sane_rate, sanitize};

/// The `Device::kind` of the chorus.
pub const KIND: &str = "builtin.chorus";

/// Parameter id: LFO rate in hertz.
pub const PARAM_RATE: u32 = 0;
/// Parameter id: modulation depth in percent.
pub const PARAM_DEPTH: u32 = 1;
/// Parameter id: centre delay in seconds.
pub const PARAM_DELAY: u32 = 2;
/// Parameter id: stereo spread in percent (0 same LFO phase, 100 opposite).
pub const PARAM_SPREAD: u32 = 3;
/// Parameter id: dry/wet mix in percent.
pub const PARAM_MIX: u32 = 4;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::log(PARAM_RATE, "Rate", 0.05, 10.0, 0.8, Unit::Hertz).group("Modulation"),
    ParamDescriptor::linear(PARAM_DEPTH, "Depth", 0.0, 100.0, 50.0, Unit::Percent)
        .group("Modulation")
        .smoothed(30.0),
    ParamDescriptor::linear(PARAM_DELAY, "Delay", 0.005, 0.04, 0.018, Unit::Seconds)
        .group("Modulation")
        .smoothed(30.0),
    ParamDescriptor::linear(PARAM_SPREAD, "Spread", 0.0, 100.0, 100.0, Unit::Percent)
        .group("Stereo")
        .smoothed(30.0),
    ParamDescriptor::linear(PARAM_MIX, "Mix", 0.0, 100.0, 50.0, Unit::Percent)
        .group("Output")
        .smoothed(20.0),
];

/// Static description and constructor of the chorus.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Chorus", false, PARAMS, || Box::new(Chorus::new()));

/// Taps per channel.
const VOICES: usize = 3;
/// Longest delay in seconds: the top delay at the top of the modulation.
const MAX_SECONDS: f64 = 0.04 * 1.5;

/// The chorus. Build it through [`INFO`] (or [`Chorus::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Chorus {
    sample_rate: f64,
    rate: f64,
    depth: Smooth,
    delay: Smooth,
    spread: Smooth,
    mix: Smooth,
    lfo: Lfo,
    lines: [DelayLine; 2],
}

impl Chorus {
    /// A chorus with the default settings at 48 kHz.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            rate: 0.8,
            depth: Smooth::new(0.5),
            delay: Smooth::new(0.018),
            spread: Smooth::new(1.0),
            mix: Smooth::new(0.5),
            lfo: Lfo::default(),
            lines: [DelayLine::default(), DelayLine::default()],
        }
    }
}

impl Default for Chorus {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Chorus {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        let max = (MAX_SECONDS * self.sample_rate).ceil() as usize + 2;
        self.lines = [DelayLine::new(max), DelayLine::new(max)];
        self.depth.set_time(30.0, self.sample_rate);
        self.delay.set_time(30.0, self.sample_rate);
        self.spread.set_time(30.0, self.sample_rate);
        self.mix.set_time(20.0, self.sample_rate);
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
        self.depth.snap();
        self.delay.snap();
        self.spread.snap();
        self.mix.snap();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        let increment = self.rate / self.sample_rate;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let phase = self.lfo.tick(increment);
            let depth = self.depth.next();
            let centre = self.delay.next() * self.sample_rate;
            let spread = self.spread.next();
            let wet = self.mix.next() as f32;
            let dry = 1.0 - wet;
            let inputs = [*l, *r];
            let mut outputs = [0.0_f32; 2];
            for (c, out) in outputs.iter_mut().enumerate() {
                let offset = if c == 1 { 0.5 * spread } else { 0.0 };
                let mut sum = 0.0;
                for v in 0..VOICES {
                    let lfo = phase.sine(offset + v as f64 / VOICES as f64);
                    sum += self.lines[c].read(centre * (1.0 + 0.5 * depth * lfo));
                }
                self.lines[c].push(flush(inputs[c]));
                *out = inputs[c] * dry + sum * (wet / VOICES as f32);
            }
            *l = outputs[0];
            *r = outputs[1];
        }
    }
}
