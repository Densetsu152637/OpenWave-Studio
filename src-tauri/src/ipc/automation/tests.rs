//! The automation gestures through the control layer, with a test clock instead of the audio
//! engine.

use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ow_engine::ControlChange;
use ow_ipc::UiCommand;
use ow_mcp::tools::TouchPhase;
use ow_model::automation::value_at;
use ow_model::{
    AutomationLane, AutomationMode, AutomationPoint, AutomationTarget, Device, DeviceId,
    EditCommand, LaneId, MixerRef, Owned, Project, Strip, StripParam, Track, TrackId, TrackKind,
};
use ow_plugin_host::{PluginCache, ThreadExecutor, scan};

use super::super::mvp::{CompilingTarget, command, edit};
use super::super::{IpcState, lock};
use super::{CONTROLLER_RELEASE, TransportClock};

/// A transport the test moves by hand.
struct Clock(Cell<Option<(f64, bool)>>);

impl Clock {
    fn playing_at(beat: f64) -> Self {
        Self(Cell::new(Some((beat, true))))
    }
    fn at(&self, beat: f64) {
        self.0.set(Some((beat, true)));
    }
    fn stop(&self) {
        let beat = self.0.get().map_or(0.0, |(beat, _)| beat);
        self.0.set(Some((beat, false)));
    }
}

impl TransportClock for Clock {
    fn transport_beats(&self) -> Option<(f64, bool)> {
        self.0.get()
    }
}

/// A state with one audio track whose strip is in `mode`.
fn session(mode: AutomationMode) -> (IpcState, CompilingTarget, TrackId) {
    let target = CompilingTarget::default();
    let state = IpcState::new();
    let track = TrackId(command(&state, &target, UiCommand::AllocIds { count: 1 })[0]);
    edit(
        &state,
        &target,
        EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned::new(Track {
                id: track,
                name: "Vocals".into(),
                color: 0,
                kind: TrackKind::Audio,
                strip: Strip::default(),
                instrument: None,
                input: None,
                monitor: Default::default(),
            })),
        },
    );
    edit(
        &state,
        &target,
        EditCommand::SetAutomationMode {
            target: MixerRef::Track(track),
            mode,
        },
    );
    (state, target, track)
}

fn project(state: &IpcState) -> Project {
    lock(&state.control).session().project().clone()
}

fn gain(track: TrackId) -> AutomationTarget {
    AutomationTarget::Strip {
        strip: MixerRef::Track(track),
        param: StripParam::Gain,
    }
}

fn lane_of(project: &Project, target: AutomationTarget) -> Option<AutomationLane> {
    project
        .automation
        .values()
        .find(|lane| lane.target == target)
        .cloned()
}

fn undo_label(state: &IpcState) -> Option<String> {
    lock(&state.control).snapshot().history.undo_label
}

#[test]
fn a_touch_while_playing_becomes_a_lane_when_the_transport_stops() {
    let (state, plan, track) = session(AutomationMode::Touch);
    let clock = Clock::playing_at(2.0);
    let target = gain(track);
    let reply = state
        .automation_touch(&plan, &clock, target, TouchPhase::Begin, Some(-6.0))
        .unwrap();
    assert!(reply.recording);
    assert_eq!(state.automation_status().recording, vec![target]);
    // The first hold of a target gives it a live slot: one recompile.
    assert!(lock(&state.control).ctx.automation.is_held(target));
    clock.at(3.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::Move, Some(0.0))
        .unwrap();
    clock.at(4.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::End, None)
        .unwrap();
    assert!(
        !lock(&state.control).ctx.automation.is_held(target),
        "touch lets go on release"
    );
    clock.at(8.0);
    state.automation_finish(&plan, Some(8.0)).unwrap();
    let lane = lane_of(&project(&state), target).expect("a lane was added");
    // Before the touch the fader's own 0 dB, the touch, then back to 0 dB.
    assert_eq!(value_at(&lane.points, 1.0), Some(0.0));
    assert_eq!(value_at(&lane.points, 2.0), Some(-6.0));
    assert_eq!(value_at(&lane.points, 3.0), Some(0.0));
    // The value held at -6 dB until the move a beat later.
    assert_eq!(value_at(&lane.points, 2.5), Some(-6.0));
    assert_eq!(undo_label(&state).as_deref(), Some("Record automation"));
    assert!(state.automation_status().recording.is_empty());
    // One undo removes the whole recording.
    command(&state, &plan, UiCommand::Undo);
    assert!(lane_of(&project(&state), target).is_none());
}

#[test]
fn a_locate_while_recording_breaks_the_segment_and_an_abandoned_pass_writes_nothing() {
    let (state, plan, track) = session(AutomationMode::Latch);
    let target = gain(track);
    let clock = Clock::playing_at(1.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::Begin, Some(-6.0))
        .unwrap();
    clock.at(2.0);
    // Jump forward: nothing is drawn between beat 2 and beat 10.
    state.automation_locate(2.0, 10.0);
    clock.at(11.0);
    state.automation_finish(&plan, Some(11.0)).unwrap();
    let points = lane_of(&project(&state), target).unwrap().points;
    assert_eq!(value_at(&points, 1.5), Some(-6.0));
    assert_eq!(
        value_at(&points, 5.0),
        Some(0.0),
        "the jumped-over range keeps the fader"
    );
    assert_eq!(value_at(&points, 10.5), Some(-6.0));
    // A pass whose transport never started leaves no lane and no held value.
    let (state, plan, track) = session(AutomationMode::Touch);
    let clock = Clock::playing_at(0.0);
    state
        .automation_touch(&plan, &clock, gain(track), TouchPhase::Begin, Some(-6.0))
        .unwrap();
    state.automation_abandon_pass();
    assert!(!lock(&state.control).ctx.automation.is_held(gain(track)));
    state.automation_finish(&plan, Some(4.0)).unwrap();
    assert!(project(&state).automation.is_empty());
}

#[test]
fn recording_writes_into_the_lane_that_plays() {
    let (state, plan, track) = session(AutomationMode::Touch);
    let target = gain(track);
    let ids = command(&state, &plan, UiCommand::AllocIds { count: 2 });
    // A disabled lane first, then the one the engine plays.
    for (id, enabled) in [(ids[0], false), (ids[1], true)] {
        edit(
            &state,
            &plan,
            EditCommand::AddLane {
                lane: AutomationLane {
                    id: LaneId(id),
                    target,
                    points: vec![AutomationPoint::linear(0.0, -12.0)],
                    enabled,
                },
            },
        );
    }
    let clock = Clock::playing_at(1.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::Begin, Some(0.0))
        .unwrap();
    state.automation_finish(&plan, Some(2.0)).unwrap();
    let lanes = project(&state).automation;
    assert_eq!(
        lanes[&LaneId(ids[0])].points.len(),
        1,
        "the disabled lane is untouched"
    );
    assert!(lanes[&LaneId(ids[1])].points.len() > 1);
}

#[test]
fn nothing_records_while_stopped_or_in_read_mode() {
    let (state, plan, track) = session(AutomationMode::Read);
    let clock = Clock::playing_at(1.0);
    let reply = state
        .automation_touch(&plan, &clock, gain(track), TouchPhase::Begin, Some(-6.0))
        .unwrap();
    assert!(!reply.recording);
    edit(
        &state,
        &plan,
        EditCommand::SetAutomationMode {
            target: MixerRef::Track(track),
            mode: AutomationMode::Latch,
        },
    );
    clock.stop();
    let reply = state
        .automation_touch(&plan, &clock, gain(track), TouchPhase::Begin, Some(-6.0))
        .unwrap();
    assert!(!reply.recording);
    state.automation_finish(&plan, Some(4.0)).unwrap();
    assert!(project(&state).automation.is_empty());
    // A target that names nothing is refused.
    let missing = AutomationTarget::Strip {
        strip: MixerRef::Track(TrackId(999_999)),
        param: StripParam::Gain,
    };
    assert!(
        state
            .automation_touch(&plan, &clock, missing, TouchPhase::Begin, Some(0.0))
            .is_err()
    );
}

#[test]
fn write_mode_overwrites_the_lane_for_the_whole_pass() {
    let (state, plan, track) = session(AutomationMode::Write);
    let target = gain(track);
    let lane = LaneId(command(&state, &plan, UiCommand::AllocIds { count: 1 })[0]);
    edit(
        &state,
        &plan,
        EditCommand::AddLane {
            lane: AutomationLane {
                id: lane,
                target,
                points: vec![
                    AutomationPoint::linear(0.0, -12.0),
                    AutomationPoint::linear(16.0, -12.0),
                ],
                enabled: true,
            },
        },
    );
    let clock = Clock::playing_at(4.0);
    state.automation_begin_pass(&plan, &clock);
    assert!(lock(&state.control).ctx.automation.is_held(target));
    clock.at(6.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::Begin, Some(-3.0))
        .unwrap();
    clock.at(7.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::End, None)
        .unwrap();
    state.automation_finish(&plan, Some(10.0)).unwrap();
    let points = lane_of(&project(&state), target).unwrap().points;
    assert_eq!(value_at(&points, 2.0), Some(-12.0), "before the pass");
    assert_eq!(
        value_at(&points, 5.0),
        Some(-12.0),
        "written at the start value"
    );
    assert_eq!(value_at(&points, 8.0), Some(-3.0), "held after the touch");
    assert_eq!(value_at(&points, 12.0), Some(-12.0), "after the pass");
}

#[test]
fn midi_learn_maps_a_controller_that_then_moves_the_parameter() {
    let (state, plan, track) = session(AutomationMode::Read);
    let target = gain(track);
    let clock = Clock(Cell::new(Some((0.0, false))));
    let status = state.midi_learn(Some(target), None, None).unwrap();
    assert_eq!(status.learning, Some(target));
    let start = Instant::now();
    let change = |value: u8| ControlChange {
        channel: 2,
        controller: 21,
        value,
    };
    state
        .controller_change(&plan, &clock, change(64), start)
        .unwrap();
    let mappings = project(&state).midi_mappings;
    assert_eq!(mappings.len(), 1);
    assert_eq!((mappings[0].channel, mappings[0].controller), (Some(2), 21));
    assert_eq!(state.automation_status().learning, None);
    // While stopped, changes are plain edits, one undo step per burst.
    for value in [0_u8, 64, 127] {
        state
            .controller_change(&plan, &clock, change(value), start)
            .unwrap();
    }
    state.controller_idle(
        &plan,
        &clock,
        start + CONTROLLER_RELEASE + Duration::from_millis(1),
    );
    let strip = project(&state).tracks[0].strip.settings;
    assert_eq!(strip.gain_db, StripParam::Gain.range().1);
    // The burst merged into one ordinary undo step; no transaction was left open.
    assert_eq!(undo_label(&state).as_deref(), Some("Change mixer"));
    assert!(!lock(&state.control).snapshot().history.in_transaction);
    command(&state, &plan, UiCommand::Undo);
    assert_eq!(project(&state).tracks[0].strip.settings.gain_db, 0.0);
    // A UI transaction open meanwhile is neither joined nor closed by controller edits.
    command(
        &state,
        &plan,
        UiCommand::Begin {
            label: "Drag".into(),
        },
    );
    let later = start + CONTROLLER_RELEASE * 3;
    state
        .controller_change(&plan, &clock, change(0), later)
        .unwrap();
    state.controller_idle(&plan, &clock, later + CONTROLLER_RELEASE);
    assert!(lock(&state.control).snapshot().history.in_transaction);
    command(&state, &plan, UiCommand::Cancel);
    assert_eq!(project(&state).tracks[0].strip.settings.gain_db, 0.0);
    // Learning the same controller again replaces its mapping.
    let pan = AutomationTarget::Strip {
        strip: MixerRef::Track(track),
        param: StripParam::Pan,
    };
    state.midi_learn(Some(pan), Some(-0.5), Some(0.5)).unwrap();
    state
        .controller_change(&plan, &clock, change(10), start)
        .unwrap();
    let mappings = project(&state).midi_mappings;
    assert_eq!(mappings.len(), 1);
    assert_eq!(mappings[0].target, pan);
    assert_eq!((mappings[0].min, mappings[0].max), (-0.5, 0.5));
    // A mapping of the controller on any channel is replaced too.
    let mut any = mappings.clone();
    any[0].channel = None;
    edit(
        &state,
        &plan,
        EditCommand::SetMidiMappings { mappings: any },
    );
    state.midi_learn(Some(target), None, None).unwrap();
    state
        .controller_change(&plan, &clock, change(10), start)
        .unwrap();
    let mappings = project(&state).midi_mappings;
    assert_eq!(mappings.len(), 1);
    assert_eq!((mappings[0].channel, mappings[0].target), (Some(2), target));
}

#[test]
fn a_mapped_controller_records_like_a_touch_and_lets_go_when_idle() {
    let (state, plan, track) = session(AutomationMode::Touch);
    let target = gain(track);
    edit(
        &state,
        &plan,
        EditCommand::SetMidiMappings {
            mappings: vec![ow_model::MidiMapping {
                channel: None,
                controller: 7,
                target,
                min: -60.0,
                max: 0.0,
            }],
        },
    );
    let clock = Clock::playing_at(1.0);
    let start = Instant::now();
    let change = |value: u8| ControlChange {
        channel: 0,
        controller: 7,
        value,
    };
    state
        .controller_change(&plan, &clock, change(0), start)
        .unwrap();
    clock.at(2.0);
    state
        .controller_change(&plan, &clock, change(0), start)
        .unwrap();
    assert!(lock(&state.control).ctx.automation.is_held(target));
    clock.at(3.0);
    state.controller_idle(&plan, &clock, start + CONTROLLER_RELEASE);
    assert!(!lock(&state.control).ctx.automation.is_held(target));
    state.automation_finish(&plan, Some(6.0)).unwrap();
    let points = lane_of(&project(&state), target).unwrap().points;
    assert_eq!(value_at(&points, 1.5), Some(-60.0));
    // The fader's static value before the touch and after the glide back.
    assert_eq!(value_at(&points, 0.5), Some(0.0));
    assert!(points.iter().all(|p| p.value <= 0.0));
}

#[test]
fn hosted_automation_range_records_plain_values() {
    let cache = PluginCache::new(Arc::new(ThreadExecutor::new()));
    cache
        .directory()
        .set(scan::scan_in_process(&ow_plugin_fixtures::gain_path()).expect("scan the fixture"));
    let plan = CompilingTarget::default();
    let state = IpcState::with_plugins(cache);
    let ids = command(&state, &plan, UiCommand::AllocIds { count: 2 });
    let (track, device) = (TrackId(ids[0]), DeviceId(ids[1]));
    let kind = format!("clap:{}", ow_plugin_fixtures::GAIN_ID);
    edit(
        &state,
        &plan,
        EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: "Vocals".into(),
                    color: 0,
                    kind: TrackKind::Audio,
                    strip: Strip {
                        inserts: vec![device],
                        automation: AutomationMode::Touch,
                        ..Strip::default()
                    },
                    instrument: None,
                    input: None,
                    monitor: Default::default(),
                },
                clips: vec![],
                devices: vec![Device {
                    id: device,
                    kind: kind.clone(),
                    name: kind,
                    enabled: true,
                    params: Default::default(),
                    state: vec![],
                    sidechain: None,
                }],
                lanes: vec![],
            }),
        },
    );
    // The fixture's gain runs from 0 to 2.
    let target = AutomationTarget::Device {
        device,
        param: ow_plugin_fixtures::PARAM_GAIN,
    };
    let clock = Clock::playing_at(1.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::Begin, Some(1.5))
        .unwrap();
    clock.at(2.0);
    state
        .automation_touch(&plan, &clock, target, TouchPhase::End, None)
        .unwrap();
    state.automation_finish(&plan, Some(4.0)).unwrap();
    let points = lane_of(&project(&state), target).expect("a lane").points;
    assert_eq!(value_at(&points, 1.5), Some(1.5));
    // Before the touch the plugin's own default.
    assert_eq!(value_at(&points, 0.5), Some(1.0));
}
