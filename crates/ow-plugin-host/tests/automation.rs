//! Automation lanes on hosted plugin parameters, in the live plan and in the offline export.
//!
//! The fixtures' tone holds a constant level and their gain effect multiplies it, so the output
//! shows the parameter the plugin had at every frame of the stream.

mod common;

use ow_engine::automation::DEVICE_GRAIN;
use ow_engine::export::render_project;
use ow_engine::{CompileContext, MAX_BLOCK, compile_project};
use ow_model::{
    AutomationLane, AutomationMode, AutomationPoint, AutomationTarget, DeviceId, EditCommand,
    Editor, LaneId, MixerRef, Project,
};
use ow_plugin_fixtures::{PARAM_GAIN, PARAM_LEVEL, PARAM_POLARITY};
use ow_plugin_host::PluginCache;

use common::*;

/// Frames of one beat at 120 BPM.
const BEAT: usize = 24_000;

struct Song {
    editor: Editor,
    gain: DeviceId,
}

/// The format's tone into its gain effect, with the model's gain at `set` when given.
fn song(tone: &str, gain: &str, set: Option<f64>) -> Song {
    let mut editor = Editor::new(Project::new("automation"));
    let params: Vec<(u32, f64)> = set.map(|value| (PARAM_GAIN, value)).into_iter().collect();
    let (_, inserts) = add_track(
        &mut editor,
        (tone, &[(PARAM_LEVEL, 1.0)]),
        &[(gain, &params)],
    );
    Song {
        editor,
        gain: inserts[0],
    }
}

impl Song {
    fn lane(&mut self, param: u32, points: &[(f64, f64)]) -> LaneId {
        let id: LaneId = self.editor.alloc_id().unwrap();
        self.editor
            .apply(EditCommand::AddLane {
                lane: AutomationLane {
                    id,
                    target: AutomationTarget::Device {
                        device: self.gain,
                        param,
                    },
                    points: points
                        .iter()
                        .map(|&(beat, value)| AutomationPoint::linear(beat, value))
                        .collect(),
                    enabled: true,
                },
            })
            .unwrap();
        id
    }

    fn project(&self) -> Project {
        self.editor.project().clone()
    }
}

fn left(interleaved: &[f32]) -> Vec<f32> {
    interleaved.iter().step_by(2).copied().collect()
}

/// The output level for a plugin gain of 1.
fn unit(tone: &str, gain: &str, cache: &PluginCache) -> f32 {
    let song = song(tone, gain, Some(1.0));
    let ctx = CompileContext::default().with_plugins(cache.fork());
    let out = render_project(&song.project(), &ctx, 4096).unwrap();
    let level = out[3000 * 2];
    assert!(level > 0.1, "{level}");
    level
}

/// A ramp from 0.2 to 1.8 over the second beat: the output follows it, and no two successive
/// changes of the parameter are more than `DEVICE_GRAIN` frames apart in the plugin's stream.
fn assert_ramp(out: &[f32], unit: f32, path: &str) {
    let out = left(out);
    let at = |frame: usize| out[frame] / unit;
    assert!(
        (at(BEAT / 2) - 0.2).abs() < 1e-4,
        "{path}: {}",
        at(BEAT / 2)
    );
    assert!(
        (at(5 * BEAT / 2) - 1.8).abs() < 1e-4,
        "{path}: {}",
        at(5 * BEAT / 2)
    );
    let changes: Vec<usize> = (BEAT + 256..2 * BEAT - 256)
        .filter(|&frame| out[frame] != out[frame - 1])
        .collect();
    assert!(changes.len() > 100, "{path}: {} changes", changes.len());
    let ends = [BEAT + 256].into_iter().chain(changes.iter().copied());
    let gap = ends
        .zip(changes.iter().copied().chain([2 * BEAT - 256]))
        .map(|(from, to)| to - from)
        .max()
        .unwrap();
    assert!(gap <= DEVICE_GRAIN, "{path}: {gap} frames between changes");
    assert!(
        changes.iter().all(|&frame| out[frame] > out[frame - 1]),
        "{path}: the ramp only rises"
    );
}

fn ramp(tone: &str, gain: &str) {
    let cache = fixture_cache();
    let unit = unit(tone, gain, &cache);
    let mut song = song(tone, gain, Some(1.0));
    song.lane(PARAM_GAIN, &[(0.0, 0.2), (1.0, 0.2), (2.0, 1.8)]);
    let ctx = CompileContext::default().with_plugins(cache);
    let project = song.project();

    let compiled = compile_project(&project, &ctx, RATE, MAX_BLOCK).unwrap();
    let live = render(&mut player(compiled), 3 * BEAT);
    assert_ramp(&live, unit, "live");

    let export = render_project(&project, &ctx.for_offline(), 3 * BEAT).unwrap();
    assert_ramp(&export, unit, "export");
}

#[test]
fn clap_lane_ramp_moves_the_parameter_live_and_in_the_export() {
    ramp(&tone_kind(), &gain_kind());
}

#[test]
fn vst3_lane_ramp_moves_the_parameter_live_and_in_the_export() {
    ramp(&vst3_tone_kind(), &vst3_gain_kind());
}

#[derive(Debug, Clone, Copy)]
enum Release {
    Remove,
    Disable,
    ModeOff,
}

/// Lanes on a parameter the model sets (gain, 0.5) and one it does not (polarity) are let go of:
/// the plugin reports and renders the model's value and its own default again.
fn restore(tone: &str, gain: &str) {
    for release in [Release::Remove, Release::Disable, Release::ModeOff] {
        let cache = fixture_cache();
        let unit = unit(tone, gain, &cache);
        let mut song = song(tone, gain, Some(0.5));
        let lanes = [
            song.lane(PARAM_GAIN, &[(0.0, 1.5)]),
            song.lane(PARAM_POLARITY, &[(0.0, 1.0)]),
        ];
        let ctx = CompileContext::default().with_plugins(cache.clone());
        let compiled = compile_project(&song.project(), &ctx, RATE, MAX_BLOCK).unwrap();
        let mut old = player(compiled);
        let automated = render(&mut old, 4096)[3000 * 2] / unit;
        assert!((automated + 1.5).abs() < 1e-4, "{release:?}: {automated}");

        let commands: Vec<EditCommand> = match release {
            Release::Remove => lanes
                .iter()
                .map(|&id| EditCommand::RemoveLane { id })
                .collect(),
            Release::Disable => lanes
                .iter()
                .map(|id| {
                    let mut lane = song.editor.project().automation[id].clone();
                    lane.enabled = false;
                    EditCommand::ReplaceLane { lane }
                })
                .collect(),
            Release::ModeOff => vec![EditCommand::SetAutomationMode {
                target: MixerRef::Track(song.editor.project().tracks[0].id),
                mode: AutomationMode::Off,
            }],
        };
        for command in commands {
            song.editor.apply(command).unwrap();
        }
        let compiled = compile_project(&song.project(), &ctx, RATE, MAX_BLOCK).unwrap();
        // The replaced plan may still run a block before the swap.
        render(&mut old, 512);
        let restored = render(&mut player(compiled), 4096)[3000 * 2] / unit;
        assert!((restored - 0.5).abs() < 1e-4, "{release:?}: {restored}");

        let plugin = cache.get(song.gain.0).unwrap();
        for (param, expected) in [(PARAM_GAIN, 0.5), (PARAM_POLARITY, 0.0)] {
            let value = plugin.param_value(param).unwrap().unwrap();
            assert!(
                (value - expected).abs() < 1e-9,
                "{release:?}: parameter {param} is {value}"
            );
        }
    }
}

#[test]
fn restore_after_a_clap_lane_is_let_go() {
    restore(&tone_kind(), &gain_kind());
}

#[test]
fn restore_after_a_vst3_lane_is_let_go() {
    restore(&vst3_tone_kind(), &vst3_gain_kind());
}
