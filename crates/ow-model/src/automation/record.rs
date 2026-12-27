//! Recording automation: what a control sent during one pass of the transport, turned into
//! breakpoints and merged into a lane.
//!
//! A [`Recorder`] collects the control's values, each stamped with the beat it was applied at,
//! for one target in one [`AutomationMode`]. It cuts what it hears into [`Segment`]s, the beat
//! ranges the recording replaces:
//!
//! * **Touch**: from a touch to its release. On release the parameter glides back to the lane
//!   over `return_beats` ([`RecordOptions`]).
//! * **Latch**: from the first touch to the end of the pass; after a release the last value
//!   holds.
//! * **Write**: the whole pass, starting from the control's value at the start.
//!
//! When the position jumps back without a [`locate`](Recorder::locate) (a loop wrap) the open
//! segment ends at the loop end and a new one starts at the loop start, so each lap overwrites
//! what it played. A locate while playing, forward or back, is reported with
//! [`locate`](Recorder::locate): the segment ends where the position left and resumes where it
//! landed, so nothing is drawn across the jump. [`apply`] merges the segments into the lane's
//! points in recording order: the recorded values are thinned ([`thin`](super::thin)) with the
//! tolerance, the lane's points inside each segment are replaced, and the lane's own value is
//! kept up to the segment's start and resumes after its end. A curved segment of the lane that a
//! recording cuts keeps its tension over the shorter span, so its remaining part bends a little
//! differently.

use super::{AutomationMode, AutomationPoint, CurveShape, thin, value_at};

/// How long a touch-mode release takes to return to the lane, in beats.
pub const TOUCH_RETURN_BEATS: f64 = 0.25;

/// A change that follows the previous one by more than this many beats is recorded as a hold of
/// the previous value up to just before it (the parameter did not move in between); closer
/// changes are joined by a straight line, like a hand moving a fader.
pub const HOLD_GAP_BEATS: f64 = 0.25;

/// After a reported locate, a value stamped within this many beats of the position the jump left
/// came from a clock that had not caught up yet: it is placed at the landing beat instead. Any
/// other stamp means the clock caught up and is used as it is.
pub const LOCATE_CATCH_UP_BEATS: f64 = 0.5;

/// How far before a change after a hold the held value is written, in beats.
pub const HOLD_EDGE_BEATS: f64 = 1.0 / 128.0;

/// Default thinning tolerance as a fraction of the target's control range.
pub const DEFAULT_TOLERANCE_FRACTION: f64 = 0.005;

/// How a segment ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentEnd {
    /// A touch was released: the value glides back to the lane.
    Return,
    /// The pass ended, or the position jumped: the lane resumes at once.
    Cut,
}

/// A beat range the recording replaces, with the values heard in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    /// First beat replaced.
    pub from: f64,
    /// Last beat recorded.
    pub to: f64,
    /// `(beat, value)` in beat order, the first at `from` and the last at `to`.
    pub values: Vec<(f64, f64)>,
    /// How it ends.
    pub end: SegmentEnd,
}

/// Collects one target's control values during one pass of the transport.
#[derive(Debug, Clone)]
pub struct Recorder {
    mode: AutomationMode,
    loop_range: Option<(f64, f64)>,
    open: Option<Segment>,
    done: Vec<Segment>,
    /// The beat of the last value heard (for wrap detection).
    last_beat: f64,
    /// The last value heard.
    last_value: Option<f64>,
    /// A touch is held.
    touching: bool,
    /// A reported locate the stamps have not caught up with yet: the beat it left and the beat
    /// it landed on.
    landing: Option<(f64, f64)>,
}

impl Recorder {
    /// A recorder for a pass in `mode` that starts at `start` (beats). In write mode `initial`
    /// is the control's value at the start (the recording begins with it); other modes start on
    /// the first touch. `loop_range` is the loop the transport wraps in, if any.
    pub fn new(
        mode: AutomationMode,
        start: f64,
        initial: Option<f64>,
        loop_range: Option<(f64, f64)>,
    ) -> Self {
        let mut recorder = Self {
            mode,
            loop_range,
            open: None,
            done: Vec::new(),
            last_beat: start,
            last_value: initial,
            touching: false,
            landing: None,
        };
        if mode == AutomationMode::Write
            && let Some(value) = initial
        {
            recorder.open_at(start, value);
        }
        recorder
    }

    /// The recording mode.
    pub fn mode(&self) -> AutomationMode {
        self.mode
    }

    /// Whether the control's value currently replaces the lane (a touch is held, a latch is
    /// engaged, or the pass writes).
    pub fn is_active(&self) -> bool {
        self.open.is_some()
    }

    fn open_at(&mut self, beat: f64, value: f64) {
        self.open = Some(Segment {
            from: beat,
            to: beat,
            values: vec![(beat, value)],
            end: SegmentEnd::Cut,
        });
    }

    fn close(&mut self, beat: f64, end: SegmentEnd) {
        if let Some(mut segment) = self.open.take() {
            if let Some(value) = self.last_value
                && segment.values.last().is_none_or(|(b, _)| *b < beat)
            {
                segment.values.push((beat, value));
            }
            segment.to = segment.values.last().map_or(beat, |(b, _)| *b);
            segment.end = end;
            self.done.push(segment);
        }
    }

    /// Handles a jump back of the position to `beat`: the open segment ends where the
    /// position left and a new one starts at `beat`.
    fn follow(&mut self, beat: f64) {
        if !beat.is_finite() || beat >= self.last_beat {
            return;
        }
        let (left, landed) = match self.loop_range {
            Some((start, end)) if beat >= start && beat < end => (end, start),
            _ => (self.last_beat, beat),
        };
        if self.open.is_some() {
            self.close(left, SegmentEnd::Cut);
            if let Some(value) = self.last_value {
                self.open_at(landed, value);
            }
        }
        self.last_beat = landed;
    }

    fn push(&mut self, beat: f64, value: f64) {
        if let Some(segment) = &mut self.open {
            match segment.values.last_mut() {
                // Two values at one beat: the later one wins.
                Some(last) if last.0 >= beat => last.1 = value,
                Some(&mut (at, held)) => {
                    if beat - at > HOLD_GAP_BEATS && held != value {
                        segment.values.push((beat - HOLD_EDGE_BEATS, held));
                    }
                    segment.values.push((beat, value));
                }
                None => segment.values.push((beat, value)),
            }
            segment.to = beat.max(segment.to);
        }
        self.last_beat = self.last_beat.max(beat);
        self.last_value = Some(value);
    }

    /// The transport jumped from `from` to `to` while playing (a locate, not a loop wrap): the
    /// open segment ends at `from` and, if the control still replaces the lane, a new one starts
    /// at `to` with the same value.
    pub fn locate(&mut self, from: f64, to: f64) {
        if !from.is_finite() || !to.is_finite() {
            return;
        }
        if self.open.is_some() {
            let from = from.max(self.last_beat);
            self.close(from, SegmentEnd::Cut);
            if let Some(value) = self.last_value {
                self.open_at(to, value);
            }
        }
        self.last_beat = to;
        self.landing = Some((from, to));
    }

    /// The beat a value stamped `beat` belongs to: until the stamps catch up with a reported
    /// locate, a stamp near the position the jump left is moved to the landing beat; the first
    /// other stamp ends the catch-up and is used as it is.
    fn stamp(&mut self, beat: f64) -> f64 {
        match self.landing {
            Some((from, to))
                if (beat - from).abs() <= LOCATE_CATCH_UP_BEATS
                    && (beat - to).abs() > LOCATE_CATCH_UP_BEATS =>
            {
                to
            }
            Some(_) => {
                self.landing = None;
                beat
            }
            None => beat,
        }
    }

    /// The control was grabbed at `beat` with `value`.
    pub fn touch(&mut self, beat: f64, value: f64) {
        if !beat.is_finite() || !value.is_finite() || self.mode == AutomationMode::Read {
            return;
        }
        let beat = self.stamp(beat);
        self.follow(beat);
        self.touching = true;
        if self.open.is_none() && self.mode.records() {
            self.last_value = Some(value);
            self.open_at(beat, value);
        }
        self.push(beat, value);
    }

    /// The control moved to `value` at `beat`. In touch mode a move without a touch counts as
    /// one (a controller has no notion of touching).
    pub fn move_to(&mut self, beat: f64, value: f64) {
        if !beat.is_finite() || !value.is_finite() {
            return;
        }
        if self.open.is_none() {
            self.touch(beat, value);
            return;
        }
        let beat = self.stamp(beat);
        self.follow(beat);
        self.push(beat, value);
    }

    /// The control was let go at `beat`.
    pub fn release(&mut self, beat: f64) {
        if !beat.is_finite() {
            return;
        }
        let beat = self.stamp(beat);
        self.follow(beat);
        self.touching = false;
        if self.mode == AutomationMode::Touch {
            let beat = beat.max(self.last_beat);
            self.close(beat, SegmentEnd::Return);
            self.last_beat = beat;
        }
    }

    /// Ends the pass at `beat` and returns the segments in recording order.
    pub fn finish(mut self, beat: f64) -> Vec<Segment> {
        let beat = if beat.is_finite() {
            beat
        } else {
            self.last_beat
        };
        self.follow(beat);
        let beat = beat.max(self.last_beat);
        self.close(beat, SegmentEnd::Cut);
        self.done
    }
}

/// How recorded segments become breakpoints.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordOptions {
    /// Thinning tolerance in the target's units: recorded points closer than this to the line
    /// through their neighbours are dropped.
    pub tolerance: f64,
    /// Glide back to the lane after a touch-mode release, in beats.
    pub return_beats: f64,
    /// The parameter's static value: what an empty lane stands for.
    pub base: f64,
    /// The target is a switch (mute): values are recorded as steps.
    pub toggle: bool,
}

impl RecordOptions {
    /// Options for a target whose control covers `min..max`, with static value `base`.
    pub fn for_range(min: f64, max: f64, base: f64, toggle: bool) -> Self {
        Self {
            tolerance: (max - min).abs() * DEFAULT_TOLERANCE_FRACTION,
            return_beats: TOUCH_RETURN_BEATS,
            base,
            toggle,
        }
    }
}

/// `points` with `segments` recorded over them, in order.
pub fn apply(
    points: &[AutomationPoint],
    segments: &[Segment],
    options: &RecordOptions,
) -> Vec<AutomationPoint> {
    // A lane that was empty holds the recorded value after the segment that ends last; every
    // other segment returns to the static value, so a jump or a lap leaves the gaps alone.
    let last_end = segments
        .iter()
        .filter(|s| !s.values.is_empty())
        .map(|s| s.to)
        .fold(f64::NEG_INFINITY, f64::max);
    let mut result = points.to_vec();
    for segment in segments {
        let hold_after = points.is_empty() && segment.to == last_end;
        result = merge(&result, segment, options, hold_after);
    }
    result
}

fn merge(
    points: &[AutomationPoint],
    segment: &Segment,
    options: &RecordOptions,
    hold_after: bool,
) -> Vec<AutomationPoint> {
    let Some(&(_, first_value)) = segment.values.first() else {
        return points.to_vec();
    };
    let last_value = segment.values.last().map_or(first_value, |(_, v)| *v);
    let shape = if options.toggle {
        CurveShape::Hold
    } else {
        CurveShape::Curve
    };
    let mut recorded: Vec<AutomationPoint> = segment
        .values
        .iter()
        .filter(|(beat, value)| beat.is_finite() && value.is_finite())
        .map(|&(beat, value)| AutomationPoint {
            beat,
            value,
            curve: 0.0,
            shape,
        })
        .collect();
    recorded.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    if options.toggle {
        // Only the changes of a switch matter.
        recorded.dedup_by(|later, earlier| later.value == earlier.value);
        if recorded.last().is_some_and(|p| p.beat < segment.to) {
            recorded.push(AutomationPoint {
                beat: segment.to,
                value: last_value,
                curve: 0.0,
                shape,
            });
        }
    } else {
        recorded = thin(&recorded, options.tolerance);
    }
    let empty = points.is_empty();
    let lane = |beat: f64| value_at(points, beat).unwrap_or(options.base);
    let from = segment.from;
    let end = match segment.end {
        SegmentEnd::Return => segment.to + options.return_beats.max(0.0),
        SegmentEnd::Cut => segment.to,
    };
    let close = |a: f64, b: f64| (a - b).abs() <= options.tolerance;

    let mut out: Vec<AutomationPoint> = points.iter().copied().filter(|p| p.beat < from).collect();
    let before = lane(from);
    if !close(before, first_value) || !empty {
        out.push(AutomationPoint::linear(from, before));
    }
    out.extend(recorded);
    match segment.end {
        SegmentEnd::Return if end > segment.to => {
            out.push(AutomationPoint::linear(end, lane(end)));
        }
        SegmentEnd::Return | SegmentEnd::Cut => {
            let after = lane(end);
            // The value resumes the lane's (the static value where it has none), except after
            // the last segment recorded into an empty lane, which holds.
            if !hold_after && !close(after, last_value) {
                out.push(AutomationPoint::linear(end, after));
            }
        }
    }
    out.extend(points.iter().copied().filter(|p| p.beat > end));
    out
}
