//! `builtin.saturation`: a waveshaper with four curves.
//!
//! The input is scaled by the drive, passed through the curve, scaled by the output gain and
//! mixed with the dry signal. The curves:
//!
//! * **Soft**: `tanh`, odd harmonics, rounds into the limit.
//! * **Hard**: a clip at plus and minus one, harsher and brighter.
//! * **Tube**: `tanh(x + 0.3) - tanh(0.3)`, asymmetric, so it adds even harmonics; the DC offset
//!   that creates is removed by a 10 Hz DC blocker.
//! * **Fold**: a triangle wavefolder; the signal reflects at plus and minus one instead of
//!   clipping, so a hard drive makes dense, inharmonic content.
//!
//! The curves are bounded: soft, hard and fold never exceed one before the output gain, tube
//! never exceeds about 1.5 (the shaper reaches 1.29 and the DC blocker can overshoot).
//!
//! # Aliasing
//!
//! The shaper runs at the project sample rate with no oversampling. A curve creates harmonics
//! above the input's, and those that land above half the sample rate fold back as inharmonic
//! aliasing, most audibly with hard clipping, folding and high drive on bright material. The
//! device has no latency in exchange (with the mix at 0 finite input comes out exactly, and a
//! sample that is not finite becomes silence); a 2x oversampled mode is a
//! possible later addition. Drive, output and mix glide over 20 ms.

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{DcBlock, Smooth, db_to_gain, dc_pole, sane_rate, sanitize};

/// The `Device::kind` of the saturation.
pub const KIND: &str = "builtin.saturation";

/// Parameter id: drive in decibels.
pub const PARAM_DRIVE: u32 = 0;
/// Parameter id: curve, an index into [`Curve`] names (soft, hard, tube, fold).
pub const PARAM_CURVE: u32 = 1;
/// Parameter id: output gain in decibels.
pub const PARAM_OUTPUT: u32 = 2;
/// Parameter id: dry/wet mix in percent.
pub const PARAM_MIX: u32 = 3;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::linear(PARAM_DRIVE, "Drive", 0.0, 40.0, 6.0, Unit::Decibels)
        .group("Shaper")
        .smoothed(20.0),
    ParamDescriptor::choice(PARAM_CURVE, "Curve", &["Soft", "Hard", "Tube", "Fold"], 0)
        .group("Shaper"),
    ParamDescriptor::linear(PARAM_OUTPUT, "Output", -24.0, 12.0, 0.0, Unit::Decibels)
        .group("Output")
        .smoothed(20.0),
    ParamDescriptor::linear(PARAM_MIX, "Mix", 0.0, 100.0, 100.0, Unit::Percent)
        .group("Output")
        .smoothed(20.0),
];

/// Static description and constructor of the saturation.
pub const INFO: DeviceInfo = DeviceInfo::new(KIND, "Saturation", false, PARAMS, || {
    Box::new(Saturation::new())
});

/// The waveshaping curves, in the order of the [`PARAM_CURVE`] choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// `tanh`.
    Soft,
    /// A clip at plus and minus one.
    Hard,
    /// An asymmetric `tanh` with even harmonics.
    Tube,
    /// A triangle wavefolder.
    Fold,
}

impl Curve {
    const ALL: [Self; 4] = [Self::Soft, Self::Hard, Self::Tube, Self::Fold];

    fn shape(self, x: f32) -> f32 {
        match self {
            Self::Soft => x.tanh(),
            Self::Hard => x.clamp(-1.0, 1.0),
            Self::Tube => (x + TUBE_BIAS).tanh() - TUBE_BIAS.tanh(),
            Self::Fold => {
                let t = (x + 1.0) * 0.25;
                1.0 - (4.0 * (t - t.floor()) - 2.0).abs()
            }
        }
    }
}

/// Input offset of the tube curve.
const TUBE_BIAS: f32 = 0.3;
/// Corner of the tube curve's DC blocker in hertz.
const DC_CORNER: f64 = 10.0;

/// The saturation. Build it through [`INFO`] (or [`Saturation::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Saturation {
    sample_rate: f64,
    curve: Curve,
    drive: Smooth,
    output: Smooth,
    mix: Smooth,
    dc_pole: f64,
    dc: [DcBlock; 2],
}

impl Saturation {
    /// A saturation with the default settings at 48 kHz.
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            curve: Curve::Soft,
            drive: Smooth::new(db_to_gain(6.0)),
            output: Smooth::new(1.0),
            mix: Smooth::new(1.0),
            dc_pole: dc_pole(DC_CORNER, 48_000.0),
            dc: [DcBlock::default(); 2],
        }
    }
}

impl Default for Saturation {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Saturation {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        self.dc_pole = dc_pole(DC_CORNER, self.sample_rate);
        for smooth in [&mut self.drive, &mut self.output, &mut self.mix] {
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
            PARAM_DRIVE => self.drive.set(db_to_gain(value)),
            PARAM_CURVE => self.curve = Curve::ALL[value as usize],
            PARAM_OUTPUT => self.output.set(db_to_gain(value)),
            PARAM_MIX => self.mix.set(value / 100.0),
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.dc.iter_mut().for_each(DcBlock::reset);
        self.drive.snap();
        self.output.snap();
        self.mix.snap();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        let curve = self.curve;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let drive = self.drive.next() as f32;
            let output = self.output.next() as f32;
            let wet = self.mix.next() as f32;
            let dry = 1.0 - wet;
            for (c, sample) in [&mut *l, &mut *r].into_iter().enumerate() {
                let input = *sample;
                let mut y = curve.shape(input * drive);
                if curve == Curve::Tube {
                    y = self.dc[c].tick(y, self.dc_pole);
                }
                *sample = input * dry + y * output * wet;
            }
        }
    }
}
