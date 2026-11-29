//! `builtin.utility`: gain, balance, stereo width and the small channel fixes.
//!
//! The stages run in a fixed order: DC block, swap left and right, invert polarity of either
//! channel, mono sum, width (mid/side), then balance and gain. At its defaults the device is a
//! bit-exact pass-through for finite input (a sample that is not finite becomes silence). Width scales the side signal (`(L - R) / 2`) and leaves the mid
//! signal alone, so 0 % is mono, 100 % is the input and 200 % doubles the side. Balance is the
//! plain balance law: moving off centre turns the opposite channel down to silence at the
//! extreme and never boosts. Gain, balance and width glide over 10 ms; a gain at the bottom of
//! its range mutes.

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{DcBlock, Smooth, db_to_gain, dc_pole, sane_rate, sanitize};

/// The `Device::kind` of the utility.
pub const KIND: &str = "builtin.utility";

/// Parameter id: gain in decibels (the minimum mutes).
pub const PARAM_GAIN: u32 = 0;
/// Parameter id: balance, -100 (left) to 100 (right) percent.
pub const PARAM_BALANCE: u32 = 1;
/// Parameter id: stereo width in percent (0 mono, 100 unchanged, 200 doubled side).
pub const PARAM_WIDTH: u32 = 2;
/// Parameter id: sum to mono, 0 off or 1 on.
pub const PARAM_MONO: u32 = 3;
/// Parameter id: invert the left channel's polarity.
pub const PARAM_INVERT_LEFT: u32 = 4;
/// Parameter id: invert the right channel's polarity.
pub const PARAM_INVERT_RIGHT: u32 = 5;
/// Parameter id: swap left and right.
pub const PARAM_SWAP: u32 = 6;
/// Parameter id: remove DC offset (a 5 Hz high-pass).
pub const PARAM_DC_BLOCK: u32 = 7;

const OFF_ON: &[&str] = &["Off", "On"];

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::linear(PARAM_GAIN, "Gain", -80.0, 24.0, 0.0, Unit::Decibels)
        .group("Level")
        .smoothed(10.0),
    ParamDescriptor::linear(PARAM_BALANCE, "Balance", -100.0, 100.0, 0.0, Unit::Percent)
        .group("Level")
        .smoothed(10.0),
    ParamDescriptor::linear(PARAM_WIDTH, "Width", 0.0, 200.0, 100.0, Unit::Percent)
        .group("Stereo")
        .smoothed(10.0),
    ParamDescriptor::choice(PARAM_MONO, "Mono", OFF_ON, 0).group("Stereo"),
    ParamDescriptor::choice(PARAM_INVERT_LEFT, "Invert left", OFF_ON, 0).group("Channels"),
    ParamDescriptor::choice(PARAM_INVERT_RIGHT, "Invert right", OFF_ON, 0).group("Channels"),
    ParamDescriptor::choice(PARAM_SWAP, "Swap L/R", OFF_ON, 0).group("Channels"),
    ParamDescriptor::choice(PARAM_DC_BLOCK, "DC block", OFF_ON, 0).group("Channels"),
];

/// Static description and constructor of the utility.
pub const INFO: DeviceInfo =
    DeviceInfo::new(KIND, "Utility", false, PARAMS, || Box::new(Utility::new()));

/// Corner of the DC blocker in hertz.
const DC_CORNER: f64 = 5.0;

/// The utility. Build it through [`INFO`] (or [`Utility::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Utility {
    sample_rate: f64,
    gain: Smooth,
    balance: Smooth,
    width: Smooth,
    mono: bool,
    invert: [bool; 2],
    swap: bool,
    dc_on: bool,
    dc_pole: f64,
    dc: [DcBlock; 2],
}

impl Utility {
    /// A utility at its defaults (a pass-through).
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            gain: Smooth::new(1.0),
            balance: Smooth::new(0.0),
            width: Smooth::new(1.0),
            mono: false,
            invert: [false; 2],
            swap: false,
            dc_on: false,
            dc_pole: dc_pole(DC_CORNER, 48_000.0),
            dc: [DcBlock::default(); 2],
        }
    }
}

impl Default for Utility {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Utility {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        self.dc_pole = dc_pole(DC_CORNER, self.sample_rate);
        for smooth in [&mut self.gain, &mut self.balance, &mut self.width] {
            smooth.set_time(10.0, self.sample_rate);
        }
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        let on = value >= 0.5;
        match id {
            PARAM_GAIN => self.gain.set(if value <= descriptor.min {
                0.0
            } else {
                db_to_gain(value)
            }),
            PARAM_BALANCE => self.balance.set(value / 100.0),
            PARAM_WIDTH => self.width.set(value / 100.0),
            PARAM_MONO => self.mono = on,
            PARAM_INVERT_LEFT => self.invert[0] = on,
            PARAM_INVERT_RIGHT => self.invert[1] = on,
            PARAM_SWAP => self.swap = on,
            PARAM_DC_BLOCK => self.dc_on = on,
            _ => {}
        }
    }

    fn reset(&mut self) {
        self.dc.iter_mut().for_each(DcBlock::reset);
        self.gain.snap();
        self.balance.snap();
        self.width.snap();
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let gain = self.gain.next() as f32;
            let balance = self.balance.next() as f32;
            let width = self.width.next() as f32;
            let (mut a, mut b) = (*l, *r);
            if self.dc_on {
                a = self.dc[0].tick(a, self.dc_pole);
                b = self.dc[1].tick(b, self.dc_pole);
            }
            if self.swap {
                std::mem::swap(&mut a, &mut b);
            }
            if self.invert[0] {
                a = -a;
            }
            if self.invert[1] {
                b = -b;
            }
            if self.mono {
                let mid = (a + b) * 0.5;
                a = mid;
                b = mid;
            }
            if width != 1.0 {
                let mid = (a + b) * 0.5;
                let side = (a - b) * 0.5 * width;
                a = mid + side;
                b = mid - side;
            }
            let gain_l = if balance > 0.0 {
                gain * (1.0 - balance)
            } else {
                gain
            };
            let gain_r = if balance < 0.0 {
                gain * (1.0 + balance)
            } else {
                gain
            };
            *l = a * gain_l;
            *r = b * gain_r;
        }
    }
}
