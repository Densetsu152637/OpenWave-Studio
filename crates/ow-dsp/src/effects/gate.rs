//! `builtin.gate`: a noise gate / downward expander with hold and optional lookahead.
//!
//! The detector is a linked peak follower (the larger of the two channels, so the image does not
//! shift) that rises at once and falls over 10 ms. The gate opens when the level reaches the
//! threshold and closes when it has stayed below `threshold - hysteresis` for the hold time.
//! While open the gain is 0 dB. While closed the gain is an expander: each decibel the level is
//! below the threshold removes `ratio - 1` decibels, never more than the range (a ratio
//! of 1 therefore never attenuates, a ratio near 100 with the full range is a hard gate). The
//! gain moves toward its target with a one-pole filter, using the attack time when it rises
//! (opening) and the release time when it falls (closing); both are time constants.
//!
//! With a lookahead the audio is delayed by that many frames while the detector sees the
//! undelayed signal, so the gate is open before a transient arrives. The delay is the device's
//! latency ([`Device::latency_frames`], whole frames); with no lookahead the latency is 0. The
//! lookahead is a choice (off, 1, 2, 5 or 10 ms). Changing it changes the latency, which the
//! engine compensates only after a recompile, so it is a setting to choose, not to automate. The
//! delay lines are written on every frame even while the lookahead is off, so switching it on
//! never replays stale audio.

use crate::device::{Device, DeviceInfo, Event, ParamDescriptor, Unit};
use crate::effects::util::{DelayLine, db_to_gain, one_pole_coef, sane_rate, sanitize};

/// The `Device::kind` of the gate.
pub const KIND: &str = "builtin.gate";

/// Parameter id: threshold in decibels (full scale).
pub const PARAM_THRESHOLD: u32 = 0;
/// Parameter id: expander ratio, 1 to 100.
pub const PARAM_RATIO: u32 = 1;
/// Parameter id: largest reduction in decibels.
pub const PARAM_RANGE: u32 = 2;
/// Parameter id: attack (opening) time constant in seconds.
pub const PARAM_ATTACK: u32 = 3;
/// Parameter id: hold time in seconds.
pub const PARAM_HOLD: u32 = 4;
/// Parameter id: release (closing) time constant in seconds.
pub const PARAM_RELEASE: u32 = 5;
/// Parameter id: lookahead, an index into [`LOOKAHEADS`] (also the reported latency).
pub const PARAM_LOOKAHEAD: u32 = 6;
/// Parameter id: hysteresis in decibels (how far below the threshold the gate closes).
pub const PARAM_HYSTERESIS: u32 = 7;

const PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor::linear(
        PARAM_THRESHOLD,
        "Threshold",
        -80.0,
        0.0,
        -40.0,
        Unit::Decibels,
    )
    .group("Gate"),
    ParamDescriptor::log(PARAM_RATIO, "Ratio", 1.0, 100.0, 10.0, Unit::None).group("Gate"),
    ParamDescriptor::linear(PARAM_RANGE, "Range", 0.0, 80.0, 60.0, Unit::Decibels).group("Gate"),
    ParamDescriptor::linear(
        PARAM_HYSTERESIS,
        "Hysteresis",
        0.0,
        12.0,
        3.0,
        Unit::Decibels,
    )
    .group("Gate"),
    ParamDescriptor::log(PARAM_ATTACK, "Attack", 0.0001, 0.1, 0.001, Unit::Seconds).group("Timing"),
    ParamDescriptor::linear(PARAM_HOLD, "Hold", 0.0, 0.5, 0.05, Unit::Seconds).group("Timing"),
    ParamDescriptor::log(PARAM_RELEASE, "Release", 0.005, 2.0, 0.1, Unit::Seconds).group("Timing"),
    ParamDescriptor::choice(
        PARAM_LOOKAHEAD,
        "Lookahead",
        &["Off", "1 ms", "2 ms", "5 ms", "10 ms"],
        0,
    )
    .group("Timing"),
];

/// Static description and constructor of the gate.
pub const INFO: DeviceInfo = DeviceInfo::new(KIND, "Gate", false, PARAMS, || Box::new(Gate::new()));

/// The lookaheads the [`PARAM_LOOKAHEAD`] choice selects, in seconds.
pub const LOOKAHEADS: [f64; 5] = [0.0, 0.001, 0.002, 0.005, 0.010];

/// Longest lookahead in seconds.
const MAX_LOOKAHEAD: f64 = 0.01;
/// Detector fall time constant in seconds.
const DETECTOR_FALL: f64 = 0.01;

/// The gate. Build it through [`INFO`] (or [`Gate::new`] and [`Device::prepare`]).
#[derive(Debug, Clone)]
pub struct Gate {
    sample_rate: f64,
    threshold_db: f64,
    ratio: f64,
    range_db: f64,
    hysteresis_db: f64,
    attack: f64,
    hold: f64,
    release: f64,
    lookahead: f64,
    // Derived.
    open_level: f32,
    close_level: f32,
    close_db: f64,
    attack_coef: f32,
    release_coef: f32,
    detector_coef: f32,
    hold_frames: u64,
    look_frames: usize,
    // State.
    lines: [DelayLine; 2],
    envelope: f32,
    open: bool,
    hold_left: u64,
    gain: f32,
    /// True from a reset until the first frame, which starts the gain at its target.
    fresh: bool,
}

impl Gate {
    /// A gate with the default settings at 48 kHz.
    pub fn new() -> Self {
        let mut gate = Self {
            sample_rate: 48_000.0,
            threshold_db: -40.0,
            ratio: 10.0,
            range_db: 60.0,
            hysteresis_db: 3.0,
            attack: 0.001,
            hold: 0.05,
            release: 0.1,
            lookahead: 0.0,
            open_level: 0.0,
            close_level: 0.0,
            close_db: 0.0,
            attack_coef: 0.0,
            release_coef: 0.0,
            detector_coef: 0.0,
            hold_frames: 0,
            look_frames: 0,
            lines: [DelayLine::default(), DelayLine::default()],
            envelope: 0.0,
            open: false,
            hold_left: 0,
            gain: 1.0,
            fresh: true,
        };
        gate.update();
        gate
    }

    fn update(&mut self) {
        let rate = self.sample_rate;
        self.close_db = self.threshold_db - self.hysteresis_db;
        self.open_level = db_to_gain(self.threshold_db) as f32;
        self.close_level = db_to_gain(self.close_db) as f32;
        self.attack_coef = one_pole_coef(self.attack * 1000.0, rate) as f32;
        self.release_coef = one_pole_coef(self.release * 1000.0, rate) as f32;
        self.detector_coef = one_pole_coef(DETECTOR_FALL * 1000.0, rate) as f32;
        self.hold_frames = (self.hold * rate).round() as u64;
        let max = if self.lines[0].max_delay() > 0.0 {
            self.lines[0].max_delay() as usize
        } else {
            0
        };
        self.look_frames = ((self.lookahead * rate).round() as usize).min(max);
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Device for Gate {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sane_rate(sample_rate);
        let max = (MAX_LOOKAHEAD * self.sample_rate).ceil() as usize + 2;
        self.lines = [DelayLine::new(max), DelayLine::new(max)];
        self.update();
        self.reset();
    }

    fn set_param(&mut self, id: u32, value: f64) {
        let Some(descriptor) = PARAMS.iter().find(|p| p.id == id) else {
            return;
        };
        let value = descriptor.clamp(value);
        match id {
            PARAM_THRESHOLD => self.threshold_db = value,
            PARAM_RATIO => self.ratio = value,
            PARAM_RANGE => self.range_db = value,
            PARAM_ATTACK => self.attack = value,
            PARAM_HOLD => self.hold = value,
            PARAM_RELEASE => self.release = value,
            PARAM_LOOKAHEAD => self.lookahead = LOOKAHEADS[value as usize],
            PARAM_HYSTERESIS => self.hysteresis_db = value,
            _ => return,
        }
        self.update();
    }

    fn reset(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        self.envelope = 0.0;
        self.open = false;
        self.hold_left = 0;
        self.gain = 1.0;
        self.fresh = true;
    }

    fn latency_frames(&self) -> u32 {
        self.look_frames as u32
    }

    fn process(&mut self, audio: &mut [&mut [f32]; 2], _events: &[Event]) {
        sanitize(audio);
        let [left, right] = audio;
        let slope = self.ratio - 1.0;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let (inl, inr) = (*l, *r);
            let peak = inl.abs().max(inr.abs());
            self.envelope = peak.max(self.envelope * self.detector_coef);
            let level = self.envelope;

            if level >= self.open_level {
                self.open = true;
                self.hold_left = self.hold_frames;
            } else if self.open {
                if level >= self.close_level {
                    self.hold_left = self.hold_frames;
                } else if self.hold_left > 0 {
                    self.hold_left -= 1;
                } else {
                    self.open = false;
                }
            }

            let target = if self.open || slope <= 0.0 {
                1.0
            } else {
                let level_db = 20.0 * f64::from(level.max(1.0e-9)).log10();
                let reduction = ((self.threshold_db - level_db) * slope).clamp(0.0, self.range_db);
                db_to_gain(-reduction) as f32
            };
            if self.fresh {
                self.gain = target;
                self.fresh = false;
            }
            let coef = if target > self.gain {
                self.attack_coef
            } else {
                self.release_coef
            };
            self.gain = target + (self.gain - target) * coef;

            let (dl, dr) = if self.look_frames > 0 {
                let delay = self.look_frames as f64;
                (self.lines[0].read(delay), self.lines[1].read(delay))
            } else {
                (inl, inr)
            };
            self.lines[0].push(inl);
            self.lines[1].push(inr);
            *l = dl * self.gain;
            *r = dr * self.gain;
        }
    }
}
