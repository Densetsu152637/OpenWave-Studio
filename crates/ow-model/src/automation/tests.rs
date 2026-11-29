use super::record::{self, RecordOptions, Recorder, Segment, SegmentEnd, apply};
use super::*;

fn p(beat: f64, value: f64) -> AutomationPoint {
    AutomationPoint::linear(beat, value)
}

fn pairs(points: &[AutomationPoint]) -> Vec<(f64, f64)> {
    points.iter().map(|p| (p.beat, p.value)).collect()
}

fn assert_points(actual: &[AutomationPoint], expected: &[(f64, f64)]) {
    let got = pairs(actual);
    assert_eq!(got.len(), expected.len(), "{got:?} vs {expected:?}");
    for (a, e) in got.iter().zip(expected) {
        assert!(
            (a.0 - e.0).abs() < 1e-9 && (a.1 - e.1).abs() < 1e-9,
            "{got:?} vs {expected:?}"
        );
    }
}

fn near(value: Option<f64>, expected: f64) {
    let value = value.expect("a value");
    assert!((value - expected).abs() < 1e-9, "{value} vs {expected}");
}

fn options() -> RecordOptions {
    RecordOptions::for_range(0.0, 1.0, 0.0, false)
}

/// A flat lane at 0 over 16 beats.
fn flat() -> Vec<AutomationPoint> {
    vec![p(0.0, 0.0), p(16.0, 0.0)]
}

/// A touch at beat 4 that ramps 0.5 to 1.0 by beat 6 in 20 control moves.
fn ramp(recorder: &mut Recorder) {
    recorder.touch(4.0, 0.5);
    for i in 1..=20 {
        let i = f64::from(i);
        recorder.move_to(4.0 + i * 0.1, 0.5 + i * 0.025);
    }
}

#[test]
fn automation_touch_recording_replaces_the_touched_range_and_returns_to_the_lane() {
    let mut recorder = Recorder::new(AutomationMode::Touch, 0.0, None, None);
    ramp(&mut recorder);
    recorder.release(6.0);
    let segments = recorder.finish(10.0);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].end, SegmentEnd::Return);
    let points = apply(&flat(), &segments, &options());
    // The 21 recorded values of the straight ramp thin to its two ends; the lane's value is
    // kept up to the touch and the release glides back to it over a quarter beat.
    assert_points(
        &points,
        &[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 0.5),
            (6.0, 1.0),
            (6.25, 0.0),
            (16.0, 0.0),
        ],
    );
    near(value_at(&points, 5.0), 0.75);
    near(value_at(&points, 8.0), 0.0);
}

#[test]
fn automation_latch_recording_holds_the_last_value_until_the_pass_ends() {
    let mut recorder = Recorder::new(AutomationMode::Latch, 0.0, None, None);
    ramp(&mut recorder);
    recorder.release(6.0);
    assert!(recorder.is_active(), "a latch stays engaged after release");
    let segments = recorder.finish(10.0);
    let points = apply(&flat(), &segments, &options());
    assert_points(
        &points,
        &[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 0.5),
            (6.0, 1.0),
            (10.0, 1.0),
            (10.0, 0.0),
            (16.0, 0.0),
        ],
    );
    near(value_at(&points, 9.0), 1.0);
    near(value_at(&points, 12.0), 0.0);
}

#[test]
fn automation_touch_without_release_is_cut_at_the_stop() {
    let mut recorder = Recorder::new(AutomationMode::Touch, 0.0, None, None);
    ramp(&mut recorder);
    let segments = recorder.finish(7.0);
    assert_eq!(segments[0].end, SegmentEnd::Cut);
    let points = apply(&flat(), &segments, &options());
    assert_points(
        &points,
        &[
            (0.0, 0.0),
            (4.0, 0.0),
            (4.0, 0.5),
            (6.0, 1.0),
            (7.0, 1.0),
            (7.0, 0.0),
            (16.0, 0.0),
        ],
    );
}

#[test]
fn automation_write_records_the_whole_pass_into_an_empty_lane() {
    let mut recorder = Recorder::new(AutomationMode::Write, 2.0, Some(0.3), None);
    recorder.move_to(5.0, 0.8);
    let segments = recorder.finish(8.0);
    let options = RecordOptions::for_range(0.0, 1.0, 0.3, false);
    let points = apply(&[], &segments, &options);
    // The value held at 0.3 until the change at beat 5 (a change after a pause is a step, not
    // a ramp from the last value).
    assert_points(
        &points,
        &[
            (2.0, 0.3),
            (5.0 - record::HOLD_EDGE_BEATS, 0.3),
            (5.0, 0.8),
            (8.0, 0.8),
        ],
    );
}

#[test]
fn automation_read_and_off_record_nothing() {
    for mode in [AutomationMode::Read, AutomationMode::Off] {
        let mut recorder = Recorder::new(mode, 0.0, Some(0.5), None);
        ramp(&mut recorder);
        recorder.release(6.0);
        assert!(recorder.finish(8.0).is_empty());
    }
}

#[test]
fn automation_latch_across_a_loop_wrap_records_each_lap() {
    let mut recorder = Recorder::new(AutomationMode::Latch, 0.0, None, Some((0.0, 8.0)));
    recorder.touch(7.5, 0.2);
    recorder.move_to(7.75, 0.4);
    recorder.move_to(0.25, 0.6);
    let segments = recorder.finish(1.0);
    assert_eq!(segments.len(), 2);
    assert_eq!((segments[0].from, segments[0].to), (7.5, 8.0));
    assert_eq!((segments[1].from, segments[1].to), (0.0, 1.0));
    let points = apply(&flat(), &segments, &options());
    assert_points(
        &points,
        &[
            (0.0, 0.0),
            (0.0, 0.4),
            (0.25, 0.6),
            (1.0, 0.6),
            (1.0, 0.0),
            (7.5, 0.0),
            (7.5, 0.2),
            (7.75, 0.4),
            (8.0, 0.4),
            (8.0, 0.0),
            (16.0, 0.0),
        ],
    );
}

#[test]
fn automation_a_locate_ends_the_segment_without_drawing_across_the_jump() {
    let mut recorder = Recorder::new(AutomationMode::Latch, 0.0, None, Some((0.0, 16.0)));
    recorder.touch(2.0, 0.5);
    // Back inside the loop range, but a locate, not a wrap: it resumes at beat 1.
    recorder.locate(3.0, 1.0);
    recorder.move_to(1.25, 0.6);
    let segments = recorder.finish(1.5);
    assert_eq!(segments.len(), 2);
    assert_eq!((segments[0].from, segments[0].to), (2.0, 3.0));
    assert_eq!((segments[1].from, segments[1].to), (1.0, 1.5));
}

#[test]
fn automation_values_from_a_lagging_clock_after_a_locate_land_at_the_new_position() {
    let mut recorder = Recorder::new(AutomationMode::Latch, 0.0, None, None);
    recorder.touch(2.0, 0.5);
    recorder.locate(3.0, 10.0);
    // The published position has not caught up: these stamps are still from before the jump.
    recorder.move_to(3.05, 0.6);
    recorder.move_to(3.1, 0.65);
    recorder.move_to(10.2, 0.7);
    let segments = recorder.finish(11.0);
    assert_eq!(segments.len(), 2);
    assert_eq!((segments[0].from, segments[0].to), (2.0, 3.0));
    assert_eq!(segments[0].values, vec![(2.0, 0.5), (3.0, 0.5)]);
    assert_eq!(segments[1].from, 10.0);
    assert_eq!(
        segments[1].values,
        vec![(10.0, 0.65), (10.2, 0.7), (11.0, 0.7)]
    );
}

#[test]
fn automation_a_stamp_far_from_both_ends_of_a_locate_is_used_as_it_is() {
    let mut recorder = Recorder::new(AutomationMode::Touch, 0.0, None, None);
    recorder.locate(3.0, 10.0);
    recorder.touch(12.0, 0.4);
    recorder.move_to(12.5, 0.6);
    recorder.release(13.0);
    let segments = recorder.finish(14.0);
    assert_eq!(segments.len(), 1);
    assert_eq!((segments[0].from, segments[0].to), (12.0, 13.0));
}

#[test]
fn automation_controller_bursts_coalesce_into_one_undo_step() {
    use crate::{EditCommand, Editor, Project};
    let mut editor = Editor::new(Project::new("p"));
    let set = |name: &str| EditCommand::SetName { name: name.into() };
    editor.apply_coalesced(set("a"), 1).unwrap();
    editor.apply_coalesced(set("b"), 1).unwrap();
    editor.apply_coalesced(set("c"), 1).unwrap();
    // Another burst, or anything else in between, starts a new step.
    editor.apply_coalesced(set("d"), 2).unwrap();
    editor.apply(set("e")).unwrap();
    editor.apply_coalesced(set("f"), 2).unwrap();
    editor.undo().unwrap();
    assert_eq!(editor.project().name, "e");
    editor.undo().unwrap();
    editor.undo().unwrap();
    assert_eq!(editor.project().name, "c");
    editor.undo().unwrap();
    assert_eq!(editor.project().name, "p");
    editor.redo().unwrap();
    assert_eq!(editor.project().name, "c");
    // A long burst stays one flat step: undo and redo it whole.
    for i in 0..10_000 {
        editor.apply_coalesced(set(&format!("n{i}")), 9).unwrap();
    }
    assert_eq!(editor.project().name, "n9999");
    editor.undo().unwrap();
    assert_eq!(editor.project().name, "c");
    editor.redo().unwrap();
    assert_eq!(editor.project().name, "n9999");
    editor.undo().unwrap();
    // Inside a transaction it joins the transaction like any edit.
    editor.begin("t");
    editor.apply_coalesced(set("g"), 3).unwrap();
    editor.cancel().unwrap();
    assert_eq!(editor.project().name, "c");
}

#[test]
fn automation_toggle_recording_writes_steps() {
    let mut recorder = Recorder::new(AutomationMode::Touch, 0.0, None, None);
    recorder.touch(2.0, 1.0);
    recorder.release(4.0);
    let segments = recorder.finish(8.0);
    let options = RecordOptions::for_range(0.0, 1.0, 0.0, true);
    let points = apply(&[], &segments, &options);
    assert_points(&points, &[(2.0, 0.0), (2.0, 1.0), (4.0, 1.0), (4.25, 0.0)]);
    assert_eq!(points[1].shape, CurveShape::Hold);
    // Muted from the touch until the glide back ends; never half-way.
    assert_eq!(value_at(&points, 1.9), Some(0.0));
    assert_eq!(value_at(&points, 4.2), Some(1.0));
    assert_eq!(value_at(&points, 4.3), Some(0.0));
}

#[test]
fn automation_thinning_keeps_the_shape_within_the_tolerance() {
    // A noisy straight line thins to its ends.
    let noisy: Vec<AutomationPoint> = (0..=100)
        .map(|i| {
            let i = f64::from(i);
            let wobble = if (i as u32).is_multiple_of(2) {
                0.001
            } else {
                -0.001
            };
            p(i * 0.1, i * 0.01 + wobble)
        })
        .collect();
    let thinned = thin(&noisy, 0.005);
    assert_eq!(thinned.len(), 2);
    // A corner survives, and every dropped point stays within the tolerance.
    let corner: Vec<AutomationPoint> = (0..=40)
        .map(|i| {
            let beat = f64::from(i) * 0.1;
            p(beat, if beat <= 2.0 { beat } else { 4.0 - beat })
        })
        .collect();
    let thinned = thin(&corner, 0.01);
    assert_points(&thinned, &[(0.0, 0.0), (2.0, 2.0), (4.0, 0.0)]);
    for point in &corner {
        let v = value_at(&thinned, point.beat).unwrap();
        assert!((v - point.value).abs() <= 0.01);
    }
    // Steps and shaped segments are kept as they are.
    let mut shaped = vec![p(0.0, 0.0), p(1.0, 0.5), p(1.0, 1.0), p(2.0, 1.0)];
    shaped[0].curve = 0.5;
    assert_eq!(thin(&shaped, 10.0).len(), 4);
}

#[test]
fn automation_segment_recorded_over_nothing_is_ignored() {
    let empty = Segment {
        from: 1.0,
        to: 2.0,
        values: Vec::new(),
        end: SegmentEnd::Cut,
    };
    assert_eq!(apply(&flat(), &[empty], &options()), flat());
}

#[test]
fn automation_shapes_start_at_zero_end_at_one_and_bend_as_documented() {
    for shape in [CurveShape::Curve, CurveShape::SCurve] {
        for curve in [-1.0, -0.4, 0.0, 0.3, 1.0] {
            assert!(shape_value(shape, curve, 0.0).abs() < 1e-12);
            assert!((shape_value(shape, curve, 1.0) - 1.0).abs() < 1e-12);
            let mut last = 0.0;
            for i in 1..=100 {
                let v = shape_value(shape, curve, f64::from(i) / 100.0);
                assert!(v >= last - 1e-12, "{shape:?} {curve} is monotonic");
                last = v;
            }
        }
    }
    assert_eq!(shape_value(CurveShape::Curve, 0.0, 0.25), 0.25);
    // Positive tension starts slowly, negative quickly.
    assert!(shape_value(CurveShape::Curve, 0.5, 0.5) < 0.5);
    assert!(shape_value(CurveShape::Curve, -0.5, 0.5) > 0.5);
    // The S-curve is symmetric about its middle and flat at the ends.
    assert!((shape_value(CurveShape::SCurve, 0.0, 0.5) - 0.5).abs() < 1e-12);
    let near_start = shape_value(CurveShape::SCurve, 0.0, 0.1);
    let near_end = shape_value(CurveShape::SCurve, 0.0, 0.9);
    assert!((near_start + near_end - 1.0).abs() < 1e-12);
    assert!(near_start < 0.1);
    assert_eq!(shape_value(CurveShape::Hold, 0.0, 0.99), 0.0);
    assert_eq!(shape_value(CurveShape::Hold, 0.0, 1.0), 1.0);
    // Out-of-range and non-finite inputs are clamped, never NaN.
    assert_eq!(shape_value(CurveShape::Curve, f64::NAN, 2.0), 1.0);
    assert_eq!(shape_value(CurveShape::SCurve, 5.0, f64::NAN), 0.0);
}

#[test]
fn automation_value_at_holds_outside_the_points_and_steps_at_shared_beats() {
    assert_eq!(value_at(&[], 1.0), None);
    let points = [p(1.0, 0.2), p(3.0, 0.6), p(3.0, 0.9), p(5.0, 0.1)];
    assert_eq!(value_at(&points, 0.0), Some(0.2));
    assert!((value_at(&points, 2.0).unwrap() - 0.4).abs() < 1e-12);
    assert_eq!(value_at(&points, 3.0), Some(0.9));
    assert_eq!(value_at(&points, 9.0), Some(0.1));
}

#[test]
fn automation_midi_mappings_match_channels_and_scale_values() {
    let mapping = MidiMapping {
        channel: Some(2),
        controller: 7,
        target: AutomationTarget::Strip {
            strip: MixerRef::Master,
            param: StripParam::Pan,
        },
        min: -1.0,
        max: 1.0,
    };
    assert!(mapping.matches(2, 7));
    assert!(!mapping.matches(3, 7));
    assert!(!mapping.matches(2, 8));
    assert!(
        MidiMapping {
            channel: None,
            ..mapping
        }
        .matches(9, 7)
    );
    assert_eq!(mapping.value(0), -1.0);
    assert_eq!(mapping.value(127), 1.0);
    assert_eq!(mapping.value(200), 1.0);
}
