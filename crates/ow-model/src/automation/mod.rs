//! Automation: breakpoint envelopes over the timeline, the modes that read and record them, MIDI
//! learn mappings, and the pure logic shared by the engine, the app and (mirrored in
//! `src/lib/automation/`) the UI.
//!
//! * A lane ([`AutomationLane`]) drives one [`AutomationTarget`]: a device parameter, addressed
//!   by device id and parameter id (the same address a hosted CLAP or VST3 plugin's parameter
//!   uses), or a strip parameter (fader gain, pan, mute, the level of the sends to one bus).
//! * Its breakpoints ([`AutomationPoint`]) are ordered by beat; between two of them the value
//!   follows the first point's [`CurveShape`] bent by its `curve` tension ([`shape_value`]).
//!   Before the first point the value is the first point's, after the last the last point's; a
//!   lane without points does nothing (the parameter keeps its static value).
//! * Each strip has an [`AutomationMode`] that applies to its own lanes and to the lanes of the
//!   devices in its slots ([`Strip::automation`](crate::Strip::automation)).
//! * Recording ([`record`]) turns the values a control sent during one pass of the transport
//!   into breakpoints, thinned with a tolerance ([`thin`]), and merges them into the lane by the
//!   mode's rules.
//! * [`MidiMapping`]s (MIDI learn) map a controller to a target and are stored in the project.

pub mod record;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

use crate::ids::{BusId, DeviceId, LaneId};
use crate::model::{MixerRef, Project};
use crate::validate::{MAX_GAIN_DB, MIN_GAIN_DB};

/// Which strip parameter an automation lane drives.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StripParam {
    /// Fader gain, in dB.
    Gain,
    /// Pan (balance on stereo strips), `-1.0` left to `1.0` right.
    Pan,
    /// Mute: `0.0` sounding, `1.0` muted; values from `0.5` up mute (format version 5).
    Mute,
    /// The level, in dB, of every send from the strip to this bus (format version 5).
    Send(BusId),
}

impl StripParam {
    /// The range a control of this parameter covers (also the range MIDI learn maps a
    /// controller onto by default).
    pub fn range(self) -> (f64, f64) {
        match self {
            Self::Gain | Self::Send(_) => (MIN_AUTOMATION_GAIN_DB, MAX_AUTOMATION_GAIN_DB),
            Self::Pan => (-1.0, 1.0),
            Self::Mute => (0.0, 1.0),
        }
    }

    /// The values the parameter can take; lane values outside are clamped when played.
    pub fn bounds(self) -> (f64, f64) {
        match self {
            Self::Gain | Self::Send(_) => (MIN_GAIN_DB, MAX_GAIN_DB),
            Self::Pan => (-1.0, 1.0),
            Self::Mute => (0.0, 1.0),
        }
    }

    /// Whether the parameter is a switch (recorded as steps, read as on from 0.5).
    pub fn is_toggle(self) -> bool {
        self == Self::Mute
    }
}

/// Lowest gain a gain or send lane's control covers, in dB (lane values may go down to
/// [`MIN_GAIN_DB`]).
pub const MIN_AUTOMATION_GAIN_DB: f64 = -60.0;
/// Highest gain a gain or send lane's control covers, in dB.
pub const MAX_AUTOMATION_GAIN_DB: f64 = 12.0;

/// What an automation lane drives.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AutomationTarget {
    /// A device parameter: a built-in device's parameter id, or a hosted plugin's.
    Device {
        /// The device.
        device: DeviceId,
        /// Parameter id.
        param: u32,
    },
    /// A strip parameter.
    Strip {
        /// The strip.
        strip: MixerRef,
        /// The parameter.
        param: StripParam,
    },
}

/// The shape of the segment from a breakpoint to the next (format version 5).
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CurveShape {
    /// Linear at tension 0, bent exponentially by the tension: positive starts slowly and ends
    /// fast, negative starts fast and ends slowly. Files before version 5 have only this shape.
    #[default]
    Curve,
    /// An S-curve: slow at both ends. Tension 0 is the classic smoothstep, positive steepens the
    /// middle, negative flattens it toward linear and beyond (fast at the ends).
    SCurve,
    /// The value holds until the next breakpoint, then jumps (a step).
    Hold,
}

/// A breakpoint of an automation lane.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    /// Position in beats.
    pub beat: f64,
    /// Value in the target's units (dB for gain and sends, -1 to 1 for pan, 0 or 1 for mute, the
    /// parameter's own units for a device).
    pub value: f64,
    /// Tension of the segment toward the next point: `-1.0` to `1.0`, `0.0` neutral.
    pub curve: f64,
    /// Shape of the segment toward the next point (format version 5; absent means
    /// [`CurveShape::Curve`]).
    #[serde(default)]
    pub shape: CurveShape,
}

impl AutomationPoint {
    /// A point at `beat` with `value` starting a linear segment.
    pub const fn linear(beat: f64, value: f64) -> Self {
        Self {
            beat,
            value,
            curve: 0.0,
            shape: CurveShape::Curve,
        }
    }
}

/// An automation lane: a breakpoint envelope over the timeline.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationLane {
    /// Id.
    pub id: LaneId,
    /// What it drives.
    pub target: AutomationTarget,
    /// Breakpoints ordered by position (two may share a beat: a vertical step).
    pub points: Vec<AutomationPoint>,
    /// Whether the lane is applied.
    pub enabled: bool,
}

/// How a strip's lanes (and the lanes of its devices) are played and recorded (format
/// version 5). Recording happens only while the transport plays.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationMode {
    /// Lanes are ignored: every parameter keeps its static value.
    Off,
    /// Lanes play; moving a control does not record.
    #[default]
    Read,
    /// Lanes play; while a control is held its value replaces the lane and is recorded, and on
    /// release the parameter glides back to the lane.
    Touch,
    /// Like touch, but after release the last value holds (and is recorded) until playback
    /// stops.
    Latch,
    /// For the whole pass the controls' values replace the strip's lanes and are recorded.
    Write,
}

impl AutomationMode {
    /// Whether lanes are played in this mode.
    pub fn reads(self) -> bool {
        self != Self::Off
    }

    /// Whether moving a control while playing records in this mode.
    pub fn records(self) -> bool {
        matches!(self, Self::Touch | Self::Latch | Self::Write)
    }
}

/// A MIDI learn mapping: a controller drives a target, its 0..127 range spread over
/// `min..max` (format version 5). A mapping whose target no longer exists does nothing.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MidiMapping {
    /// MIDI channel 0 to 15, or `None` for any channel.
    pub channel: Option<u8>,
    /// Controller number 0 to 127.
    pub controller: u8,
    /// What it drives.
    pub target: AutomationTarget,
    /// Value at controller value 0.
    pub min: f64,
    /// Value at controller value 127.
    pub max: f64,
}

impl MidiMapping {
    /// Whether a control change on `channel` (0 to 15) for `controller` drives this mapping.
    pub fn matches(&self, channel: u8, controller: u8) -> bool {
        self.controller == controller && self.channel.is_none_or(|c| c == channel)
    }

    /// The target value for controller value `value` (0 to 127; larger values clamp).
    pub fn value(&self, value: u8) -> f64 {
        let t = f64::from(value.min(127)) / 127.0;
        self.min + (self.max - self.min) * t
    }
}

impl Project {
    /// The strip whose [`AutomationMode`] governs `target`: the strip itself for a strip
    /// parameter, the strip whose instrument or insert slot holds the device for a device
    /// parameter. `None` when that strip or device does not exist.
    pub fn automation_owner(&self, target: AutomationTarget) -> Option<MixerRef> {
        match target {
            AutomationTarget::Strip { strip, .. } => self.strip(strip).map(|_| strip),
            AutomationTarget::Device { device, .. } => self
                .tracks
                .iter()
                .find(|t| t.instrument == Some(device) || t.strip.inserts.contains(&device))
                .map(|t| MixerRef::Track(t.id))
                .or_else(|| {
                    self.buses
                        .iter()
                        .find(|b| b.strip.inserts.contains(&device))
                        .map(|b| MixerRef::Bus(b.id))
                })
                .or_else(|| {
                    self.master
                        .inserts
                        .contains(&device)
                        .then_some(MixerRef::Master)
                }),
        }
    }

    /// The mode `target` plays and records in ([`AutomationMode::Read`] when it has no owner).
    pub fn automation_mode(&self, target: AutomationTarget) -> AutomationMode {
        self.automation_owner(target)
            .and_then(|strip| self.strip(strip))
            .map_or(AutomationMode::Read, |strip| strip.automation)
    }

    /// The value `target` has without automation, where the model holds it: a strip's gain,
    /// pan, mute (0 or 1) or the level of its first send to the bus, or a device parameter the
    /// model sets. `None` for a device parameter at its default (the device's descriptor
    /// knows it) and for targets that do not exist.
    pub fn static_value(&self, target: AutomationTarget) -> Option<f64> {
        match target {
            AutomationTarget::Strip { strip, param } => {
                let strip = self.strip(strip)?;
                match param {
                    StripParam::Gain => Some(strip.settings.gain_db),
                    StripParam::Pan => Some(strip.settings.pan),
                    StripParam::Mute => Some(if strip.settings.mute { 1.0 } else { 0.0 }),
                    StripParam::Send(bus) => strip
                        .sends
                        .iter()
                        .find(|send| send.target == bus)
                        .map(|send| send.level_db),
                }
            }
            AutomationTarget::Device { device, param } => {
                self.devices.get(&device)?.params.get(&param).copied()
            }
        }
    }
}

/// Largest absolute tension that is read as exactly linear.
const LINEAR_EPSILON: f64 = 1e-9;
/// Steepness of [`CurveShape::Curve`] at full tension: `(e^(k t) - 1) / (e^k - 1)` with
/// `k = CURVE_STEEPNESS * curve`.
pub const CURVE_STEEPNESS: f64 = 6.0;

/// Fraction `0..=1` of the way from a segment's start value to its end value at position
/// `t` (`0..=1`, clamped) for `shape` with tension `curve` (clamped to -1..1). Exactly 0 at
/// `t = 0` and 1 at `t = 1` for every shape but [`CurveShape::Hold`], which stays 0 until
/// `t = 1`.
pub fn shape_value(shape: CurveShape, curve: f64, t: f64) -> f64 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let curve = if curve.is_finite() {
        curve.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    match shape {
        CurveShape::Hold => {
            if t >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        CurveShape::Curve => {
            if curve.abs() < LINEAR_EPSILON {
                t
            } else {
                let k = CURVE_STEEPNESS * curve;
                (k * t).exp_m1() / k.exp_m1()
            }
        }
        CurveShape::SCurve => {
            // t^a / (t^a + (1 - t)^a): a = 2 at tension 0, 8 at +1, 0.5 at -1.
            let a = 2.0 * 4.0_f64.powf(curve);
            let rise = t.powf(a);
            let fall = (1.0 - t).powf(a);
            if rise + fall == 0.0 {
                t
            } else {
                rise / (rise + fall)
            }
        }
    }
}

/// The value of the segment from `from` to `to` at `beat` (expected between the two).
pub fn segment_value(from: &AutomationPoint, to: &AutomationPoint, beat: f64) -> f64 {
    let span = to.beat - from.beat;
    if span <= 0.0 {
        return to.value;
    }
    let fraction = shape_value(from.shape, from.curve, (beat - from.beat) / span);
    from.value + (to.value - from.value) * fraction
}

/// The value of an envelope with these points at `beat`, or `None` when it has no points.
/// Points must be ordered by beat; where two share a beat the later one wins from that beat on.
pub fn value_at(points: &[AutomationPoint], beat: f64) -> Option<f64> {
    let first = points.first()?;
    let next = points.partition_point(|p| p.beat <= beat);
    Some(match next {
        0 => first.value,
        n if n == points.len() => points[n - 1].value,
        n => segment_value(&points[n - 1], &points[n], beat),
    })
}

/// The points left after removing every point that lies within `tolerance` (in value units) of
/// the linear path through the points kept around it (Ramer-Douglas-Peucker, measured
/// vertically). The first and last points always stay, as does each pair of points that share
/// a beat (a step). Points that start a curved or held segment stay too, since a straight line
/// does not describe what follows them. A tolerance of 0 removes only exactly collinear points.
pub fn thin(points: &[AutomationPoint], tolerance: f64) -> Vec<AutomationPoint> {
    let n = points.len();
    if n <= 2 {
        return points.to_vec();
    }
    let tolerance = if tolerance.is_finite() {
        tolerance.max(0.0)
    } else {
        0.0
    };
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    for (i, kept) in keep.iter_mut().enumerate() {
        let step = (i > 0 && points[i - 1].beat == points[i].beat)
            || (i + 1 < n && points[i + 1].beat == points[i].beat);
        // A point that ends a shaped segment stays with the point that starts it.
        let ends_shaped = i > 0 && shaped_start(&points[i - 1]);
        if shaped_start(&points[i]) || step || ends_shaped {
            *kept = true;
        }
    }
    // Simplify each run between two kept points.
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for (i, _) in keep.iter().enumerate().skip(1).filter(|(_, kept)| **kept) {
        if i > start + 1 {
            stack.push((start, i));
        }
        start = i;
    }
    while let Some((a, b)) = stack.pop() {
        let (pa, pb) = (&points[a], &points[b]);
        let mut worst = (0.0_f64, 0);
        for (i, p) in points.iter().enumerate().take(b).skip(a + 1) {
            let line = if pb.beat > pa.beat {
                pa.value + (pb.value - pa.value) * (p.beat - pa.beat) / (pb.beat - pa.beat)
            } else {
                pa.value
            };
            let distance = (p.value - line).abs();
            if distance > worst.0 {
                worst = (distance, i);
            }
        }
        if worst.0 > tolerance {
            let i = worst.1;
            keep[i] = true;
            if i > a + 1 {
                stack.push((a, i));
            }
            if b > i + 1 {
                stack.push((i, b));
            }
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

fn shaped_start(point: &AutomationPoint) -> bool {
    point.shape != CurveShape::Curve || point.curve.abs() >= LINEAR_EPSILON
}
