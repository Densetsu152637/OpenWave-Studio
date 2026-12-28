//! Automation from a hand on a control and from MIDI controllers (stage 21): `automation_touch`,
//! `midi_learn`, the automation half of `transport_play` and `transport_stop`, and the
//! controller thread.
//!
//! Lanes, modes and mappings are ordinary edit commands (`add_lane`, `replace_lane`,
//! `set_automation_mode`, `set_midi_mappings`); what lives here is the gesture.
//!
//! * **Touch.** While the transport plays and the control's strip is in touch, latch or write
//!   mode, `automation_touch` (`begin`, `move`, `end`) holds the value in the engine's
//!   [`AutomationControls`](ow_engine::AutomationControls) (the lane is overridden at once; a
//!   target held for the first time costs one recompile) and feeds an
//!   [`ow_model::automation::record::Recorder`], stamping each value with the transport position
//!   the engine last published ([`TransportClock`]: block-accurate, one device buffer at most
//!   behind). Otherwise it answers `recording: false` and the UI makes an ordinary edit.
//! * **Passes.** `transport_play` starts a pass: every lane of a strip in write mode is held at
//!   its value and recorded from the play position. `transport_stop` ends it: each recorder's
//!   segments are thinned and merged into the target's lane (one is added when there is none),
//!   all in one undo step named "Record automation", and every held value is let go. A loop wrap
//!   is seen as the position jumping back to the loop start.
//! * **MIDI learn.** `midi_learn` arms a target; the next control change from any MIDI input
//!   becomes a [`MidiMapping`] (replacing one for the same channel and controller). Mapped
//!   changes move their target: as a touch while recording (a controller cannot say when it is
//!   let go, so [`CONTROLLER_RELEASE`] without a change releases it), as plain edits otherwise:
//!   the edits of one burst (changes less than [`CONTROLLER_RELEASE`] apart) merge into one undo
//!   step through [`Control::edit_coalesced`], so no transaction spans calls and UI or agent
//!   transactions, cancel, undo and imports are never touched; any other edit in between starts
//!   a new step.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ow_engine::{ControlChange, Engine, TransportCommand};
use ow_ipc::{AutomationStatus, TouchReply, UiCommand};
use ow_mcp::tools::TouchPhase;
use ow_model::automation::record::{RecordOptions, Recorder, apply};
use ow_model::automation::value_at;
use ow_model::validate::{MAX_GAIN_DB, MIN_GAIN_DB};
use ow_model::{
    AutomationLane, AutomationMode, AutomationTarget, EditCommand, LaneId, MidiMapping, Project,
    StripParam,
};
use ow_plugin_host::PluginCache;
use tauri::{AppHandle, Manager};

use super::control::{Control, PlanTarget};
use super::{IpcState, blocking, lock};
use crate::engine::EngineState;

/// A controller that sends nothing for this long is let go.
pub const CONTROLLER_RELEASE: Duration = Duration::from_millis(400);

/// Control changes waiting for the controller thread.
const CONTROLLER_QUEUE: usize = 1024;

/// Where the transport is: beats and whether it is moving (the engine, or a test clock).
pub trait TransportClock {
    /// The position in beats and whether the transport plays, or `None` with no audio running.
    fn transport_beats(&self) -> Option<(f64, bool)>;
}

impl TransportClock for Engine {
    fn transport_beats(&self) -> Option<(f64, bool)> {
        Engine::transport_beats(self)
    }
}

/// One pass of the transport being recorded.
struct Pass {
    /// The project the pass started in ([`Control::epoch`]).
    epoch: u64,
    recorders: BTreeMap<AutomationTarget, Recorder>,
}

/// An armed MIDI learn.
#[derive(Debug, Clone, Copy)]
struct Learn {
    target: AutomationTarget,
    min: f64,
    max: f64,
}

/// Automation gesture state, beside the control (always locked after it).
#[derive(Default)]
pub struct AutomationState {
    pass: Option<Pass>,
    learn: Option<Learn>,
    /// Mapped controllers recording as a touch, with the time of their last change.
    held_controllers: BTreeMap<AutomationTarget, Instant>,
    /// The current burst of plain controller edits: its coalescing key and the time of its last
    /// change.
    burst: Option<(u64, Instant)>,
    /// The next burst's key.
    next_burst: u64,
}

fn loop_of(project: &Project) -> Option<(f64, f64)> {
    project
        .settings
        .loop_range
        .filter(|range| range.end > range.start)
        .map(|range| (range.start, range.end))
}

/// The range a control of `target` covers, whether it is a switch, and its static value.
/// `plugins` knows the ranges of hosted parameters.
fn describe(
    project: &Project,
    plugins: Option<&PluginCache>,
    target: AutomationTarget,
) -> Option<((f64, f64), bool, f64)> {
    match target {
        AutomationTarget::Strip { param, .. } => {
            let base = project.static_value(target).unwrap_or(0.0);
            Some((param.range(), param.is_toggle(), base))
        }
        AutomationTarget::Device { device, param } => {
            let kind = &project.devices.get(&device)?.kind;
            let descriptor = ow_ipc::device_descriptors()
                .into_iter()
                .find(|d| &d.kind == kind)
                .and_then(|d| d.params.into_iter().find(|p| p.id == param));
            let hosted = plugins
                .and_then(|plugins| plugins.directory().find(kind))
                .and_then(|info| info.param(param).cloned());
            let value = project.static_value(target);
            Some(match (descriptor, hosted) {
                (Some(p), _) => (
                    (p.min, p.max),
                    !p.choices.is_empty(),
                    value.unwrap_or(p.default),
                ),
                (None, Some(p)) => ((p.min, p.max), p.stepped, value.unwrap_or(p.default)),
                // A plugin that is not installed: nobody knows the range.
                (None, None) => ((0.0, 1.0), false, value.unwrap_or(0.0)),
            })
        }
    }
}

/// The lane of `target` the engine plays (the first enabled one with points), else the first
/// enabled one, else none (a lane is then added).
fn played_lane(project: &Project, target: AutomationTarget) -> Option<&AutomationLane> {
    let mut lanes = project
        .automation
        .values()
        .filter(|lane| lane.target == target && lane.enabled);
    let first = lanes.clone().next();
    lanes.find(|lane| !lane.points.is_empty()).or(first)
}

/// Refuses a target that names nothing in the project.
fn check_target(project: &Project, target: AutomationTarget) -> Result<(), String> {
    let exists = match target {
        AutomationTarget::Strip { strip, param } => {
            project.strip(strip).is_some()
                && match param {
                    StripParam::Send(bus) => project.bus(bus).is_some(),
                    _ => true,
                }
        }
        AutomationTarget::Device { device, .. } => project.devices.contains_key(&device),
    };
    if exists {
        Ok(())
    } else {
        Err(format!("{target:?} names nothing in the project"))
    }
}

/// The plain edit that sets `target` to `value` (outside recording).
fn static_edit(project: &Project, target: AutomationTarget, value: f64) -> Option<EditCommand> {
    match target {
        AutomationTarget::Strip { strip, param } => {
            let current = project.strip(strip)?;
            let mut settings = current.settings;
            match param {
                StripParam::Gain => settings.gain_db = value.clamp(MIN_GAIN_DB, MAX_GAIN_DB),
                StripParam::Pan => settings.pan = value.clamp(-1.0, 1.0),
                StripParam::Mute => settings.mute = value >= 0.5,
                StripParam::Send(bus) => {
                    let mut sends = current.sends.clone();
                    for send in sends.iter_mut().filter(|send| send.target == bus) {
                        send.level_db = value.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
                    }
                    return Some(EditCommand::SetSends {
                        target: strip,
                        sends,
                    });
                }
            }
            Some(EditCommand::SetStripSettings {
                target: strip,
                settings,
            })
        }
        AutomationTarget::Device { device, param } => Some(EditCommand::SetDeviceParam {
            device,
            param,
            value: Some(value),
        }),
    }
}

/// A touch gesture on `target` under the control lock. Returns whether it records.
fn touch(
    control: &mut Control,
    state: &mut AutomationState,
    plan: &dyn PlanTarget,
    clock: &dyn TransportClock,
    target: AutomationTarget,
    phase: TouchPhase,
    value: Option<f64>,
) -> Result<bool, String> {
    let project = control.session().project();
    check_target(project, target)?;
    let mode = project.automation_mode(target);
    let Some((beat, true)) = clock.transport_beats() else {
        return Ok(false);
    };
    if !mode.records() {
        return Ok(false);
    }
    let value = match phase {
        TouchPhase::End => None,
        TouchPhase::Begin | TouchPhase::Move => Some(
            value
                .filter(|v| v.is_finite())
                .ok_or("touch begin and move need a finite `value`")?,
        ),
    };
    let loop_range = loop_of(project);
    let epoch = control.epoch();
    if state.pass.as_ref().is_some_and(|pass| pass.epoch != epoch) {
        state.pass = None;
    }
    let pass = state.pass.get_or_insert_with(|| Pass {
        epoch,
        recorders: BTreeMap::new(),
    });
    let recorder = pass
        .recorders
        .entry(target)
        .or_insert_with(|| Recorder::new(mode, beat, None, loop_range));
    let controls = Arc::clone(&control.ctx.automation);
    let mut recompile = false;
    match (phase, value) {
        (TouchPhase::Begin, Some(value)) => {
            recorder.touch(beat, value);
            recompile = controls.hold(target, value).map_err(|e| e.to_string())?;
        }
        (TouchPhase::Move, Some(value)) => {
            recorder.move_to(beat, value);
            recompile = controls.hold(target, value).map_err(|e| e.to_string())?;
        }
        _ => {
            recorder.release(beat);
            // A latch holds until the pass ends; write mode records the whole pass.
            if mode == AutomationMode::Touch {
                controls.release(target);
            }
        }
    }
    if recompile {
        control.apply_to_engine(plan);
    }
    Ok(true)
}

impl IpcState {
    /// Starts playback, and with it an automation pass: the lanes of strips in write mode are
    /// held at their current value and recorded from here.
    pub fn transport_play(&self, engine: &Engine) -> Result<(), String> {
        self.automation_begin_pass(engine, engine);
        if engine.send_transport(TransportCommand::Play) {
            Ok(())
        } else {
            self.automation_abandon_pass();
            Err("the audio engine is not running".into())
        }
    }

    /// Drops the pass (and every held value) without writing it: the transport did not start.
    pub fn automation_abandon_pass(&self) {
        let control = lock(&self.control);
        let mut state = lock(&self.automation);
        state.pass = None;
        state.held_controllers.clear();
        control.ctx.automation.release_all();
    }

    /// Moves the transport to `beats`; a pass being recorded ends its segments where the position
    /// left and resumes them where it lands (nothing is drawn across the jump).
    pub fn transport_locate(&self, engine: &Engine, beats: f64) -> Result<(), String> {
        let from = engine.transport_beats();
        if !engine.send_transport(TransportCommand::LocateBeats(beats)) {
            return Err("the audio engine is not running".into());
        }
        if let Some((from, true)) = from {
            self.automation_locate(from, beats);
        }
        Ok(())
    }

    /// Tells the pass being recorded that the position jumped from `from` to `to` (beats).
    pub fn automation_locate(&self, from: f64, to: f64) {
        let mut state = lock(&self.automation);
        if let Some(pass) = &mut state.pass {
            for recorder in pass.recorders.values_mut() {
                recorder.locate(from, to);
            }
        }
    }

    /// The automation half of starting playback (see [`transport_play`](Self::transport_play)).
    pub fn automation_begin_pass(&self, plan: &dyn PlanTarget, clock: &dyn TransportClock) {
        let mut control = lock(&self.control);
        let mut state = lock(&self.automation);
        let epoch = control.epoch();
        if state.pass.as_ref().is_some_and(|pass| pass.epoch == epoch) {
            return;
        }
        let project = control.session().project();
        let plugins = control.plugins();
        let beat = clock.transport_beats().map_or(0.0, |(beat, _)| beat);
        let loop_range = loop_of(project);
        let mut recorders = BTreeMap::new();
        let mut held = Vec::new();
        for lane in project.automation.values().filter(|lane| lane.enabled) {
            if project.automation_mode(lane.target) != AutomationMode::Write
                || recorders.contains_key(&lane.target)
            {
                continue;
            }
            let Some((_, _, base)) = describe(project, plugins, lane.target) else {
                continue;
            };
            let initial = value_at(&lane.points, beat).unwrap_or(base);
            recorders.insert(
                lane.target,
                Recorder::new(AutomationMode::Write, beat, Some(initial), loop_range),
            );
            held.push((lane.target, initial));
        }
        state.pass = Some(Pass { epoch, recorders });
        let controls = Arc::clone(&control.ctx.automation);
        let mut recompile = false;
        for (target, value) in held {
            recompile |= controls.hold(target, value).unwrap_or(false);
        }
        drop(state);
        if recompile {
            control.apply_to_engine(plan);
        }
    }

    /// A touch gesture on a control: records it while playing in a recording mode (see the
    /// module docs).
    pub fn automation_touch(
        &self,
        plan: &dyn PlanTarget,
        clock: &dyn TransportClock,
        target: AutomationTarget,
        phase: TouchPhase,
        value: Option<f64>,
    ) -> Result<TouchReply, String> {
        let mut control = lock(&self.control);
        let mut state = lock(&self.automation);
        let recording = touch(&mut control, &mut state, plan, clock, target, phase, value)?;
        Ok(TouchReply { recording })
    }

    /// Ends the automation pass at `end` (beats; the last recorded beat when unknown): merges
    /// what was recorded into the lanes as one undo step and lets every held value go.
    pub fn automation_finish(&self, plan: &dyn PlanTarget, end: Option<f64>) -> Result<(), String> {
        let mut control = lock(&self.control);
        let pass = {
            let mut state = lock(&self.automation);
            state.held_controllers.clear();
            state.pass.take()
        };
        control.ctx.automation.release_all();
        let Some(pass) = pass.filter(|pass| pass.epoch == control.epoch()) else {
            return Ok(());
        };
        let project = control.session().project().clone();
        let mut edits = Vec::new();
        let mut added = Vec::new();
        for (target, recorder) in pass.recorders {
            let segments = recorder.finish(end.unwrap_or(f64::NAN));
            if segments.is_empty() || check_target(&project, target).is_err() {
                continue;
            }
            let Some(((min, max), toggle, base)) = describe(&project, control.plugins(), target)
            else {
                continue;
            };
            let options = RecordOptions::for_range(min, max, base, toggle);
            match played_lane(&project, target) {
                Some(lane) => edits.push(EditCommand::ReplaceLane {
                    lane: AutomationLane {
                        points: apply(&lane.points, &segments, &options),
                        ..lane.clone()
                    },
                }),
                None => added.push((target, apply(&[], &segments, &options))),
            }
        }
        if !added.is_empty() {
            let ids = control
                .command(
                    UiCommand::AllocIds {
                        count: added.len() as u32,
                    },
                    plan,
                )?
                .ids;
            for ((target, points), id) in added.into_iter().zip(ids) {
                edits.push(EditCommand::AddLane {
                    lane: AutomationLane {
                        id: LaneId(id),
                        target,
                        points,
                        enabled: true,
                    },
                });
            }
        }
        if edits.is_empty() {
            return Ok(());
        }
        control.command(
            UiCommand::Begin {
                label: "Record automation".into(),
            },
            plan,
        )?;
        let applied = control.command(
            UiCommand::Edit {
                edit: EditCommand::Batch { commands: edits },
            },
            plan,
        );
        control.command(UiCommand::End, plan)?;
        applied.map(|_| ())
    }

    /// Arms MIDI learn for `target` (the next control change maps to it, spread over `min..max`,
    /// by default the target's range), or disarms it with `None`.
    pub fn midi_learn(
        &self,
        target: Option<AutomationTarget>,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Result<AutomationStatus, String> {
        let control = lock(&self.control);
        let mut state = lock(&self.automation);
        state.learn = match target {
            None => None,
            Some(target) => {
                let project = control.session().project();
                check_target(project, target)?;
                let ((low, high), _, _) = describe(project, control.plugins(), target)
                    .ok_or("the target has no value")?;
                let min = min.unwrap_or(low);
                let max = max.unwrap_or(high);
                if !min.is_finite() || !max.is_finite() {
                    return Err("min and max must be finite".into());
                }
                Some(Learn { target, min, max })
            }
        };
        Ok(status(&state))
    }

    /// What is being recorded and the armed learn target.
    pub fn automation_status(&self) -> AutomationStatus {
        status(&lock(&self.automation))
    }

    /// One control change from a MIDI input (the controller thread calls this).
    pub fn controller_change(
        &self,
        plan: &dyn PlanTarget,
        clock: &dyn TransportClock,
        change: ControlChange,
        now: Instant,
    ) -> Result<(), String> {
        let mut control = lock(&self.control);
        let mut state = lock(&self.automation);
        if let Some(learn) = state.learn.take() {
            let mut mappings = control.session().project().midi_mappings.clone();
            // A mapping of the same controller on this channel or on any channel is replaced.
            mappings.retain(|m| {
                !(m.controller == change.controller
                    && m.channel.is_none_or(|c| c == change.channel))
            });
            mappings.push(MidiMapping {
                channel: Some(change.channel),
                controller: change.controller,
                target: learn.target,
                min: learn.min,
                max: learn.max,
            });
            drop(state);
            return control
                .command(
                    UiCommand::Edit {
                        edit: EditCommand::SetMidiMappings { mappings },
                    },
                    plan,
                )
                .map(|_| ());
        }
        let project = control.session().project();
        let moves: Vec<(AutomationTarget, f64)> = project
            .midi_mappings
            .iter()
            .filter(|m| m.matches(change.channel, change.controller))
            .filter(|m| check_target(project, m.target).is_ok())
            .map(|m| (m.target, m.value(change.value)))
            .collect();
        let playing = clock.transport_beats().is_some_and(|(_, playing)| playing);
        for (target, value) in moves {
            let project = control.session().project();
            if playing && project.automation_mode(target).records() {
                let phase = if state.held_controllers.contains_key(&target) {
                    TouchPhase::Move
                } else {
                    TouchPhase::Begin
                };
                state.held_controllers.insert(target, now);
                touch(
                    &mut control,
                    &mut state,
                    plan,
                    clock,
                    target,
                    phase,
                    Some(value),
                )?;
            } else if let Some(edit) = static_edit(project, target, value) {
                let key = match state.burst {
                    Some((key, at)) if now.duration_since(at) < CONTROLLER_RELEASE => key,
                    _ => {
                        state.next_burst += 1;
                        state.next_burst
                    }
                };
                state.burst = Some((key, now));
                control.edit_coalesced(edit, key, plan)?;
            }
        }
        Ok(())
    }

    /// Lets go of controllers that stopped sending and closes a finished burst of edits.
    pub fn controller_idle(&self, plan: &dyn PlanTarget, clock: &dyn TransportClock, now: Instant) {
        let mut control = lock(&self.control);
        let mut state = lock(&self.automation);
        let stale: Vec<AutomationTarget> = state
            .held_controllers
            .iter()
            .filter(|(_, at)| now.duration_since(**at) >= CONTROLLER_RELEASE)
            .map(|(target, _)| *target)
            .collect();
        for target in stale {
            state.held_controllers.remove(&target);
            let _ = touch(
                &mut control,
                &mut state,
                plan,
                clock,
                target,
                TouchPhase::End,
                None,
            );
        }
        if state
            .burst
            .is_some_and(|(_, at)| now.duration_since(at) >= CONTROLLER_RELEASE)
        {
            state.burst = None;
        }
    }
}

fn status(state: &AutomationState) -> AutomationStatus {
    AutomationStatus {
        recording: state
            .pass
            .as_ref()
            .map(|pass| pass.recorders.keys().copied().collect())
            .unwrap_or_default(),
        learning: state.learn.map(|learn| learn.target),
    }
}

/// Starts the thread that turns MIDI control changes into learned mappings and parameter moves.
/// It runs for the life of the app (it ends when the MIDI hub drops its sender).
pub fn start_controller_thread(app: &AppHandle) {
    let (sender, receiver) = mpsc::sync_channel::<ControlChange>(CONTROLLER_QUEUE);
    app.state::<EngineState>()
        .engine()
        .midi()
        .set_control_listener(Some(sender));
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("openwave-controllers".into())
        .spawn(move || {
            loop {
                let engine = app.state::<EngineState>();
                let ipc = app.state::<IpcState>();
                match receiver.recv_timeout(Duration::from_millis(100)) {
                    Ok(change) => {
                        if let Err(error) = ipc.controller_change(
                            engine.engine(),
                            engine.engine(),
                            change,
                            Instant::now(),
                        ) {
                            eprintln!("[openwave] MIDI control change: {error}");
                        }
                        // Busy traffic on one controller must not keep another one held.
                        ipc.controller_idle(engine.engine(), engine.engine(), Instant::now());
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        ipc.controller_idle(engine.engine(), engine.engine(), Instant::now());
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
    if let Err(error) = spawned {
        eprintln!("[openwave] could not start the MIDI controller thread: {error}");
    }
}

/// A touch gesture on a control (`phase` `begin`, `move` with `value`, `end`). Answers whether
/// it records; when not, the UI makes an ordinary edit.
#[tauri::command]
pub async fn automation_touch(
    app: AppHandle,
    target: AutomationTarget,
    phase: TouchPhase,
    value: Option<f64>,
) -> Result<TouchReply, String> {
    blocking(move || {
        let engine = app.state::<EngineState>();
        app.state::<IpcState>().automation_touch(
            engine.engine(),
            engine.engine(),
            target,
            phase,
            value,
        )
    })
    .await
}

/// Arms MIDI learn for `target` (or disarms it when `target` is null).
#[tauri::command]
pub async fn midi_learn(
    app: AppHandle,
    target: Option<AutomationTarget>,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<AutomationStatus, String> {
    blocking(move || app.state::<IpcState>().midi_learn(target, min, max)).await
}

#[cfg(test)]
mod tests;
