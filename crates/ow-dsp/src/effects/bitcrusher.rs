//! `builtin.bitcrusher`: bit-depth reduction and sample-rate reduction.
//!
//! Every `downsample` frames the input is sampled and quantized to a grid of `2^(1 - bits)`
//! (rounding to the nearest step, so zero stays zero) and that value is held until the next
//! sample. The factor may be fractional, in which case the hold lengths alternate. Neither stage
//! is band-limited: the aliasing and the quantization noise are the effect. At 24 bits the
//! quantizer is bypassed and at a factor of 1 every frame is sampled. Bits and the factor take
//! effect at once; the mix glides over 20 ms. With the mix at 0 the output is the input exactly (a sample that is not finite becomes silence).

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{Smooth, sane_rate, sanitize};

/// The `Device::kind` of the bitcrusher.
pub const KIND: &str = "builtin.bitcrusher";

/// Parameter id: bit depth, 1 to 24.
pub const PARAM_BITS: u32 = 0;
/// Parameter id: sample-rate reduction factor, 1 (none) to 64.
pub const PARAM_DOWNSAMPLE: u32 = 1;
/// Parameter id: dry/wet mix in percent.
pub const PARAM_MIX: u32 = 2;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::linear(PARAM_BITS, "Bit depth", 1.0, 24.0, 8.0, Unit::None).group("Crush"),
    ParamDescriptor::log(PARAM_DOWNSAMPLE, "Downsample", 1.0, 64.0, 1.0, Unit::None).group("Crush"),
    ParamDescriptor::linear(PARAM_MIX, "Mix", 0.0, 100.0, 100.0, Unit::Percent)
        .group("Output")
        .smoothed(20.0),
];

/// Static description and constructor of the bitcrusher.
pub const INFO: DeviceInfo = DeviceInfo::new(KIND, "Bitcrusher", false, PARAMS, || {
    Box::new(Bitcrusher::new())
});

/// The bitcrusher. Build it through [`INFO`] (or [`Bitcrusher::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Bitcrusher {
    bits: f64,
    /// Quantizer step (0 for none).
    step: f32,
    factor: f64,
    /// Frames since the last sample, counted up to `factor`.
    phase: f64,
    held: [f32; 2],
    /// True from a reset until the first frame: the first frame is always sampled.
    fresh: bool,
    mix: Smooth,
}

impl Bitcrusher {
    /// A bitcrusher with the default settings.
    pub fn new() -> Self {
        let mut crusher = Self {
            bits: 8.0,
            step: 0.0,
            factor: 1.0,
            phase: 0.0,
            held: [0.0; 2],
            fresh: true,
            mix: Smooth::new(1.0),
        };
        crusher.update();
        crusher
    }

    fn update(&mut self) {
        self.step = if self.bits >= 24.0 {
            0.0
        } else {
            (1.0 - self.bits).exp2() as f32
        };
        self.phase = if self.fresh {
            self.factor - 1.0
        } else {
            self.phase.min(self.factor - 1.0)
        };
    }

    fn quantize(&self, x: f32) -> f32 {
        if self.step > 0.0 {
            (x / self.step).round() * self.step
        } else {
            x
        }
    }
}

impl Default for Bitcrusher {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Bitcrusher {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.mix.set_time(20.0, sane_rate(sample_rate));
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_BITS => self.bits = value,
            PARAM_DOWNSAMPLE => self.factor = value,
            PARAM_MIX => self.mix.set(value / 100.0),
            _ => {}
        }
        self.update();
    }

    fn reset(&mut self) {
        self.fresh = true;
        self.phase = self.factor - 1.0;
        self.held = [0.0; 2];
        self.mix.snap();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        self.fresh = false;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let wet = self.mix.next() as f32;
            let dry = 1.0 - wet;
            self.phase += 1.0;
            if self.phase >= self.factor {
                self.phase -= self.factor;
                self.held = [self.quantize(*l), self.quantize(*r)];
            }
            *l = *l * dry + self.held[0] * wet;
            *r = *r * dry + self.held[1] * wet;
        }
    }
}
