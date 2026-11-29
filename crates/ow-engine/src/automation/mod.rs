//! Automation playback: breakpoint envelopes applied sample-accurately, and the live values a
//! touched control sends.
//!
//! # Design
//!
//! The compiler turns each enabled lane of a strip whose [`AutomationMode`] reads into an
//! [`Envelope`]: the lane's breakpoints converted from beats to fractional timeline samples
//! through the tempo map (so a tempo ramp moves them), values clamped to the target's bounds.
//! Between two breakpoints the curve is evaluated on the sample axis with
//! [`ow_model::automation::shape_value`], the same function the UI draws with; under a constant
//! tempo that is exactly the beat-axis curve.
//!
//! The node that owns the parameter evaluates the envelope itself, from the block's
//! [`BlockTiming`] (spans of consecutive timeline samples, so a loop wrap inside a block is
//! exact; while stopped or counting in, the value at the transport position):
//!
//! * **Mixer parameters** (fader gain, mute, pan, send level) are rendered per sample by
//!   [`AutoParam::render`] into a preallocated buffer: [`StripGainNode`] multiplies by
//!   `10^(dB/20)` per sample (mute ramps over [`MUTE_RAMP_FRAMES`] to avoid a click), and
//!   [`AutoPanNode`] recomputes the pan law per sample.
//! * **Device parameters** (built-in `ow-dsp` devices, and the same address for hosted plugins)
//!   stay app-free: `ow-dsp` devices only ever see [`Device::set_param`](ow_dsp::Device). The
//!   [`DeviceNode`](crate::DeviceNode) splits its `process` call into sub-blocks of at most
//!   [`DEVICE_GRAIN`] frames, cut also at every breakpoint and span boundary, and sets each
//!   automated parameter to the envelope's value at the start of every sub-block (the device's
//!   own parameter smoothing then interpolates). Events are rebased into each sub-block.
//!   Built-in devices render block-size independently, so splitting changes nothing else.
//!
//! # Live values
//!
//! [`AutomationControls`] is a fixed table of atomics shared by every compile (like the loudness
//! meter state). The control thread [`hold`](AutomationControls::hold)s a target while a
//! control is touched (or latched, or written) and sets its value; the node reads the slot once
//! per block and, while it is held, uses that value instead of the envelope (ramped across the
//! block). A target gets a slot the first time it is held; the compiler connects slots to nodes,
//! so a target that was never held before needs one recompile to start responding (`hold`
//! reports it). Reading a slot is two relaxed atomic loads: no lock, no allocation.
//!
//! Recording happens on the control thread: it stamps each value it holds with the transport
//! position and merges the pass into the lane with [`ow_model::automation::record`].

mod nodes;

pub use nodes::{AutoPanNode, MUTE_RAMP_FRAMES, StripGainNode};

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ow_model::automation::record::TOUCH_RETURN_BEATS;
use ow_model::automation::{AutomationMode, AutomationPoint, CurveShape, shape_value};
use ow_model::{AutomationTarget, Project, StripParam};

use crate::transport::{BlockTiming, Timeline};

/// Longest sub-block a device node renders between automation updates, in frames.
pub const DEVICE_GRAIN: usize = 32;

/// A breakpoint on the timeline-sample axis.
#[derive(Debug, Clone, Copy, PartialEq)]
struct EnvPoint {
    sample: f64,
    value: f64,
    curve: f64,
    shape: CurveShape,
}

/// `sample` rounded to the whole sample when it is within 1e-6 of one: a breakpoint meant to sit
/// on a sample (a beat that converts to it with rounding error) then switches on that sample.
fn snap(sample: f64) -> f64 {
    let whole = sample.round();
    if (sample - whole).abs() < 1e-6 {
        whole
    } else {
        sample
    }
}

/// A compiled automation envelope: breakpoints at fractional timeline samples. Cheap to clone
/// (the points are shared).
#[derive(Debug, Clone)]
pub struct Envelope {
    points: Arc<[EnvPoint]>,
}

impl Envelope {
    /// The envelope of `points` (ordered by beat) at `sample_rate` through `timeline`, with every
    /// value clamped to `min..=max`. `None` for an empty lane.
    pub fn new(
        points: &[AutomationPoint],
        timeline: &Timeline,
        sample_rate: u32,
        (min, max): (f64, f64),
    ) -> Option<Self> {
        if points.is_empty() {
            return None;
        }
        let points: Vec<EnvPoint> = points
            .iter()
            .map(|p| EnvPoint {
                sample: snap(timeline.beat_to_sample(p.beat, sample_rate)),
                value: p.value.clamp(min, max),
                curve: p.curve,
                shape: p.shape,
            })
            .collect();
        Some(Self {
            points: points.into(),
        })
    }

    /// Number of breakpoints.
    pub fn len(&self) -> usize {
        self.points.len()
    }

    /// Always false: an envelope has at least one point.
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Moves `cursor` to the last point at or before `sample` (0 when `sample` precedes every
    /// point). Steps forward one point at a time while playing forward and searches after a
    /// jump, so a sequential walk costs O(1) per call.
    fn seek(&self, sample: f64, cursor: &mut usize) -> usize {
        let points = &self.points;
        let n = points.len();
        let mut c = (*cursor).min(n - 1);
        if c > 0 && sample < points[c].sample {
            c = points
                .partition_point(|p| p.sample <= sample)
                .saturating_sub(1);
        } else {
            let mut steps = 0;
            while c + 1 < n && points[c + 1].sample <= sample {
                c += 1;
                steps += 1;
                if steps == 4 {
                    c = points
                        .partition_point(|p| p.sample <= sample)
                        .saturating_sub(1);
                    break;
                }
            }
        }
        *cursor = c;
        c
    }

    /// The value at timeline sample `sample`. `cursor` is the caller's position hint.
    pub fn value_at(&self, sample: f64, cursor: &mut usize) -> f64 {
        let c = self.seek(sample, cursor);
        let points = &self.points;
        let from = points[c];
        if sample < from.sample || c + 1 == points.len() {
            return from.value;
        }
        let to = points[c + 1];
        let span = to.sample - from.sample;
        if span <= 0.0 {
            return to.value;
        }
        let fraction = shape_value(from.shape, from.curve, (sample - from.sample) / span);
        from.value + (to.value - from.value) * fraction
    }

    /// The first breakpoint strictly after `sample`, if any.
    pub fn next_point_after(&self, sample: f64, cursor: &mut usize) -> Option<f64> {
        let c = self.seek(sample, cursor);
        let points = &self.points;
        if sample < points[c].sample {
            return Some(points[c].sample);
        }
        points[c + 1..]
            .iter()
            .map(|p| p.sample)
            .find(|s| *s > sample)
    }
}

/// One slot of [`AutomationControls`].
#[derive(Debug, Default)]
struct LiveSlot {
    /// `f64` bits.
    value: AtomicU64,
    held: AtomicBool,
}

/// The live values of touched controls, shared by the control thread (writer) and the nodes of
/// every plan (readers). Fixed capacity, allocated once.
#[derive(Debug)]
pub struct AutomationControls {
    slots: Box<[LiveSlot]>,
    /// Target to slot, on the control thread only (the audio thread never takes it).
    index: Mutex<HashMap<AutomationTarget, usize>>,
}

impl Default for AutomationControls {
    fn default() -> Self {
        Self::with_capacity(Self::CAPACITY)
    }
}

/// [`AutomationControls::hold`] found no free slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlsFull;

impl std::fmt::Display for ControlsFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "at most {} parameters can be controlled live",
            AutomationControls::CAPACITY
        )
    }
}

impl std::error::Error for ControlsFull {}

impl AutomationControls {
    /// Slots in a default table.
    pub const CAPACITY: usize = 4096;

    /// A table with `capacity` slots.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: (0..capacity).map(|_| LiveSlot::default()).collect(),
            index: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AutomationTarget, usize>> {
        self.index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn slot_of(&self, target: AutomationTarget) -> Option<usize> {
        self.lock().get(&target).copied()
    }

    /// Holds `target` at `value`: from the next block its node uses `value` instead of the lane.
    /// Returns true when the target got its slot just now, in which case the project must be
    /// recompiled before a node listens to it. Control thread.
    pub fn hold(&self, target: AutomationTarget, value: f64) -> Result<bool, ControlsFull> {
        let (slot, new) = {
            let mut index = self.lock();
            match index.get(&target) {
                Some(slot) => (*slot, false),
                None => {
                    let slot = index.len();
                    if slot >= self.slots.len() {
                        return Err(ControlsFull);
                    }
                    index.insert(target, slot);
                    (slot, true)
                }
            }
        };
        let slot = &self.slots[slot];
        slot.value.store(value.to_bits(), Ordering::Relaxed);
        slot.held.store(true, Ordering::Release);
        Ok(new)
    }

    /// Lets `target` go: its node follows the lane (or the static value) again.
    pub fn release(&self, target: AutomationTarget) {
        if let Some(slot) = self.slot_of(target) {
            self.slots[slot].held.store(false, Ordering::Release);
        }
    }

    /// Lets every target go.
    pub fn release_all(&self) {
        for slot in self.slots.iter() {
            slot.held.store(false, Ordering::Release);
        }
    }

    /// Whether `target` is held.
    pub fn is_held(&self, target: AutomationTarget) -> bool {
        self.slot_of(target)
            .is_some_and(|slot| self.slots[slot].held.load(Ordering::Acquire))
    }

    /// Every target that has a slot (held now or before).
    pub fn targets(&self) -> Vec<AutomationTarget> {
        self.lock().keys().copied().collect()
    }

    /// The live reader of `target`'s slot, if it has one (compile time).
    pub fn live(self: &Arc<Self>, target: AutomationTarget) -> Option<LiveValue> {
        self.slot_of(target).map(|slot| LiveValue {
            controls: Arc::clone(self),
            slot,
        })
    }
}

/// A node's handle on one live slot.
#[derive(Debug, Clone)]
pub struct LiveValue {
    controls: Arc<AutomationControls>,
    slot: usize,
}

impl LiveValue {
    /// The held value, or `None` when the control is not held. Audio thread: two atomic loads.
    pub fn get(&self) -> Option<f64> {
        let slot = &self.controls.slots[self.slot];
        if slot.held.load(Ordering::Acquire) {
            Some(f64::from_bits(slot.value.load(Ordering::Relaxed)))
        } else {
            None
        }
    }
}

/// Calls `run(frames, start_sample)` for consecutive runs that tile the block's frames:
/// `Some(sample)` for a run of consecutive timeline samples starting at `sample`, `None` for
/// frames during which the position holds (stopped, counting in) at the transport position.
pub(crate) fn for_each_run(
    timing: &BlockTiming<'_>,
    mut run: impl FnMut(std::ops::Range<usize>, Option<u64>),
) {
    let frames = timing.frames();
    let mut covered = 0;
    for span in timing.spans() {
        if span.frame() > covered {
            run(covered..span.frame(), None);
        }
        run(span.frame_range(), Some(span.start_sample()));
        covered = span.frame() + span.frames();
    }
    if covered < frames {
        run(covered..frames, None);
    }
}

/// The timeline sample at block frame `frame` and the first frame after it that does not
/// continue the same run of samples.
pub(crate) fn sample_at(timing: &BlockTiming<'_>, frame: usize) -> (f64, usize) {
    let position = timing.transport().position as f64;
    for span in timing.spans() {
        if frame < span.frame() {
            // In the held part before this span.
            return (position, span.frame());
        }
        let end = span.frame() + span.frames();
        if frame < end {
            return (
                span.start_sample() as f64 + (frame - span.frame()) as f64,
                end,
            );
        }
    }
    (position, timing.frames())
}

/// A glide from a released live value back to the lane (or the static value).
#[derive(Debug, Clone, Copy)]
struct Glide {
    from: f64,
    /// Frames of the glide done so far.
    done: usize,
    /// Its length in frames ([`TOUCH_RETURN_BEATS`] at the release position).
    len: usize,
    /// A switch or choice: it holds `from` and steps at the end, as the recording does.
    step: bool,
}

impl Glide {
    /// Blends `target` toward it at the glide's progress after `advance` more frames.
    fn blend(&self, target: f64, advance: usize) -> f64 {
        let t = ((self.done + advance) as f64 / self.len.max(1) as f64).min(1.0);
        if self.step {
            return if t >= 1.0 { target } else { self.from };
        }
        self.from + (target - self.from) * t
    }
}

/// One automated parameter as a node applies it: its envelope (when its lane plays) and its
/// live slot (when its strip records), over the parameter's static value.
///
/// A held live value ramps in across a block, from the value the parameter had (the previous
/// block's, or for a node built while the control was already held, the lane's value at the
/// block start, so the recompile a first hold causes does not step). On release the parameter
/// glides back to the lane over [`TOUCH_RETURN_BEATS`], the same return the recording writes.
#[derive(Debug, Clone)]
pub struct AutoParam {
    envelope: Option<Envelope>,
    live: Option<LiveValue>,
    static_value: f64,
    sample_rate: u32,
    /// A switch or a choice: never interpolated by a glide.
    toggle: bool,
    cursor: usize,
    /// The value applied at the end of the last block (or sub-block).
    last: Option<f64>,
    /// The live value was applied last.
    was_held: bool,
    glide: Option<Glide>,
}

impl AutoParam {
    /// A parameter following `envelope` (if any), overridden by `live` while held, otherwise at
    /// `static_value`, in a plan at `sample_rate`.
    pub fn new(
        envelope: Option<Envelope>,
        live: Option<LiveValue>,
        static_value: f64,
        sample_rate: u32,
    ) -> Self {
        Self {
            envelope,
            live,
            static_value,
            sample_rate,
            toggle: false,
            cursor: 0,
            last: None,
            was_held: false,
            glide: None,
        }
    }

    /// Marks the parameter as a switch or choice: a release returns to the lane with a step at
    /// the end of the return instead of a ramp.
    pub fn toggle(mut self, toggle: bool) -> Self {
        self.toggle = toggle;
        self
    }

    /// Whether anything can move the parameter (an envelope or a live slot).
    pub fn is_dynamic(&self) -> bool {
        self.envelope.is_some() || self.live.is_some()
    }

    fn at(&mut self, sample: f64) -> f64 {
        match &self.envelope {
            Some(envelope) => envelope.value_at(sample, &mut self.cursor),
            None => self.static_value,
        }
    }

    /// The live value when the control is held.
    fn held(&self) -> Option<f64> {
        self.live.as_ref().and_then(LiveValue::get)
    }

    /// Frames of the return glide at the block's position.
    fn glide_frames(&self, timing: &BlockTiming<'_>) -> usize {
        let timeline = timing.timeline();
        let rate = self.sample_rate.max(1);
        let beat = timeline.sample_to_beat(timing.transport().position, rate);
        let frames = timeline.beat_to_sample(beat + TOUCH_RETURN_BEATS, rate)
            - timeline.beat_to_sample(beat, rate);
        if frames.is_finite() {
            (frames.round() as usize).clamp(1, 1 << 22)
        } else {
            1
        }
    }

    /// Notes a release (held last time, not now): a glide back starts from the last value.
    fn start_glide_on_release(&mut self, timing: &BlockTiming<'_>) {
        if self.was_held {
            self.was_held = false;
            if let Some(from) = self.last {
                self.glide = Some(Glide {
                    from,
                    done: 0,
                    len: self.glide_frames(timing),
                    step: self.toggle,
                });
            }
        }
    }

    /// Writes the parameter's value for every frame of the block into `out` (at least
    /// `timing.frames()` long).
    pub fn render(&mut self, timing: &BlockTiming<'_>, out: &mut [f64]) {
        let frames = timing.frames().min(out.len());
        let out = &mut out[..frames];
        if let Some(value) = self.held() {
            let from = match self.last {
                Some(last) => last,
                None => {
                    let (sample, _) = sample_at(timing, 0);
                    self.at(sample)
                }
            };
            let step = (value - from) / frames.max(1) as f64;
            for (i, slot) in out.iter_mut().enumerate() {
                *slot = from + step * (i + 1) as f64;
            }
            if let Some(last) = out.last_mut() {
                *last = value;
            }
            self.last = Some(value);
            self.was_held = true;
            self.glide = None;
            return;
        }
        self.start_glide_on_release(timing);
        if self.envelope.is_none() {
            out.fill(self.static_value);
        } else {
            let position = timing.transport().position as f64;
            for_each_run(timing, |range, start| match start {
                Some(start) => {
                    for (offset, frame) in range.enumerate() {
                        out[frame] = self.at(start as f64 + offset as f64);
                    }
                }
                None => {
                    let value = self.at(position);
                    out[range].fill(value);
                }
            });
        }
        if let Some(mut glide) = self.glide {
            for (i, slot) in out.iter_mut().enumerate() {
                *slot = glide.blend(*slot, i + 1);
            }
            glide.done += frames;
            self.glide = (glide.done < glide.len).then_some(glide);
        }
        self.last = out.last().copied();
    }

    /// The value to set at block frame `frame` (for a device's sub-block), `None` when only the
    /// static value applies (nothing to set), and how many frames from `frame` the value may be
    /// held before a breakpoint or a jump of the position (at least 1, at most `limit`).
    pub fn value_for_sub_block(
        &mut self,
        timing: &BlockTiming<'_>,
        frame: usize,
        limit: usize,
    ) -> (Option<f64>, usize) {
        let limit = limit.max(1);
        if let Some(value) = self.held() {
            self.last = Some(value);
            self.was_held = true;
            self.glide = None;
            return (Some(value), limit);
        }
        self.start_glide_on_release(timing);
        let (sample, run_end) = sample_at(timing, frame);
        let mut frames = limit.min(run_end.saturating_sub(frame)).max(1);
        let target = match &self.envelope {
            Some(envelope) => {
                if let Some(next) = envelope.next_point_after(sample, &mut self.cursor) {
                    let until = (next - sample).ceil();
                    if until >= 1.0 && until < frames as f64 {
                        frames = until as usize;
                    }
                }
                self.at(sample)
            }
            // The static value was set when the node was built; only a glide moves it.
            None if self.glide.is_none() => return (None, limit),
            None => self.static_value,
        };
        let value = match self.glide {
            Some(mut glide) => {
                let value = glide.blend(target, 0);
                glide.done += frames;
                self.glide = (glide.done < glide.len).then_some(glide);
                if self.glide.is_none() {
                    // The glide's last step lands on the target.
                    target
                } else {
                    value
                }
            }
            None => target,
        };
        self.last = Some(value);
        (Some(value), frames)
    }
}

/// The automation the compiler builds for a project: which targets have a playing envelope or a
/// live slot.
pub(crate) struct ProjectAutomation<'a> {
    project: &'a Project,
    timeline: &'a Timeline,
    sample_rate: u32,
    controls: Option<&'a Arc<AutomationControls>>,
    /// The first enabled lane with points of each target.
    lanes: HashMap<AutomationTarget, &'a ow_model::AutomationLane>,
}

impl<'a> ProjectAutomation<'a> {
    pub(crate) fn new(
        project: &'a Project,
        timeline: &'a Timeline,
        sample_rate: u32,
        controls: Option<&'a Arc<AutomationControls>>,
    ) -> Self {
        let mut lanes = HashMap::new();
        for lane in project.automation.values() {
            if lane.enabled && !lane.points.is_empty() {
                lanes.entry(lane.target).or_insert(lane);
            }
        }
        Self {
            project,
            timeline,
            sample_rate,
            controls,
            lanes,
        }
    }

    /// The parameter ids of `device` that have a playing lane or a live slot.
    pub(crate) fn device_params(&self, device: ow_model::DeviceId) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .lanes
            .keys()
            .chain(
                self.controls
                    .map(|controls| controls.targets())
                    .unwrap_or_default()
                    .iter(),
            )
            .filter_map(|target| match *target {
                AutomationTarget::Device { device: d, param } if d == device => Some(param),
                _ => None,
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// The mode of the strip that owns `target` (a device's strip is the one whose slot holds
    /// it).
    fn mode(&self, target: AutomationTarget) -> AutomationMode {
        self.project.automation_mode(target)
    }

    /// The automation of `target` with the given value bounds and static value, or `None` when
    /// nothing moves it (no playing lane, no live slot).
    pub(crate) fn param(
        &self,
        target: AutomationTarget,
        bounds: (f64, f64),
        static_value: f64,
        toggle: bool,
    ) -> Option<AutoParam> {
        let mode = self.mode(target);
        let envelope = if mode.reads() {
            self.lanes.get(&target).and_then(|lane| {
                Envelope::new(&lane.points, self.timeline, self.sample_rate, bounds)
            })
        } else {
            None
        };
        let live = if mode.records() {
            self.controls.and_then(|controls| controls.live(target))
        } else {
            None
        };
        let param = AutoParam::new(
            envelope,
            live,
            static_value.clamp(bounds.0, bounds.1),
            self.sample_rate,
        )
        .toggle(toggle);
        param.is_dynamic().then_some(param)
    }

    /// The automation of a strip parameter.
    pub(crate) fn strip(
        &self,
        strip: ow_model::MixerRef,
        param: StripParam,
        static_value: f64,
    ) -> Option<AutoParam> {
        self.param(
            AutomationTarget::Strip { strip, param },
            param.bounds(),
            static_value,
            param.is_toggle(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_model::automation::value_at;
    use ow_model::time::{TempoMap, TimeSignatureMap};

    /// The envelope agrees with the model's curve at any sample, walked forward, backward or at
    /// random (the cursor is only a hint).
    #[test]
    fn automation_envelope_matches_the_model_in_any_order() {
        let points: Vec<AutomationPoint> = (0..40_u32)
            .map(|i| AutomationPoint {
                beat: f64::from(i) * 0.5 + if i == 7 { 0.0 } else { 0.1 },
                value: f64::from((i * 7) % 11),
                curve: f64::from(i % 5) * 0.5 - 1.0,
                shape: [CurveShape::Curve, CurveShape::SCurve, CurveShape::Hold][i as usize % 3],
            })
            .collect();
        let timeline = Timeline::new(TempoMap::default(), TimeSignatureMap::default());
        let envelope = Envelope::new(&points, &timeline, 48_000, (-1e9, 1e9)).unwrap();
        let samples: Vec<f64> = (0..2000_u32)
            .map(|i| f64::from(i) * 271.337)
            .chain((0..2000_u32).rev().map(|i| f64::from(i) * 271.337))
            .chain((0..500_u32).map(|i| f64::from((i * 7919) % 2000) * 271.337))
            .collect();
        let mut cursor = 0;
        for sample in samples {
            let want = value_at(&points, sample / 24_000.0).unwrap();
            let got = envelope.value_at(sample, &mut cursor);
            assert!(
                (got - want).abs() < 1e-9,
                "sample {sample}: {got} vs {want}"
            );
        }
    }
}
