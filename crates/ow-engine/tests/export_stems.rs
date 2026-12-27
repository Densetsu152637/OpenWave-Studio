//! Stems (the post-fader output of every strip that feeds the master directly, with no master
//! processing) sum to the unprocessed mix, on a fixture with buses and a send. Run with
//! `cargo test -p ow-engine --test export_stems`.

use std::path::PathBuf;

use ow_engine::CompileContext;
use ow_engine::export::{
    export_frames, render_project, render_range, render_strip, stem_strips,
    without_master_processing,
};
use ow_model::{
    AutomationLane, AutomationPoint, AutomationTarget, Device, DeviceBundle, DeviceSlot,
    EditCommand, Editor, MixerRef, Project, StripParam, bundle,
};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demo_song.owave")
}

/// The demo song with processing on the master that the stems must leave out: a limiter, a lower
/// fader, a pan and a gain lane.
fn project() -> Project {
    let mut editor = Editor::new(bundle::load(&fixture()).unwrap());
    let id = editor.alloc_id().unwrap();
    editor
        .apply(EditCommand::InsertDevice {
            slot: DeviceSlot::Insert {
                strip: MixerRef::Master,
                index: 0,
            },
            bundle: Box::new(DeviceBundle {
                device: Device {
                    id,
                    kind: "builtin.limiter".into(),
                    name: "Limiter".into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![],
                    sidechain: None,
                },
                lanes: vec![],
            }),
        })
        .unwrap();
    let mut settings = editor.project().master.settings;
    settings.gain_db = -4.0;
    settings.pan = 0.5;
    editor
        .apply(EditCommand::SetStripSettings {
            target: MixerRef::Master,
            settings,
        })
        .unwrap();
    let lane = editor.alloc_id().unwrap();
    editor
        .apply(EditCommand::AddLane {
            lane: AutomationLane {
                id: lane,
                target: AutomationTarget::Strip {
                    strip: MixerRef::Master,
                    param: StripParam::Gain,
                },
                points: vec![
                    AutomationPoint::linear(0.0, -9.0),
                    AutomationPoint::linear(8.0, -2.0),
                ],
                enabled: true,
            },
        })
        .unwrap();
    editor.project().clone()
}

fn peak_db(signal: impl Iterator<Item = f32>) -> f32 {
    20.0 * signal.fold(0.0_f32, |m, s| m.max(s.abs())).log10()
}

#[test]
fn stems_sum_to_the_unprocessed_mix() {
    let project = project();
    assert!(!project.buses.is_empty());
    assert!(
        project.tracks.iter().any(|t| !t.strip.sends.is_empty()),
        "the fixture has a send"
    );
    let ctx = CompileContext::new(fixture());
    let frames = usize::try_from(export_frames(&project)).unwrap();
    let dry = without_master_processing(&project);
    let mix = render_project(&dry, &ctx, frames).unwrap();
    let strips = stem_strips(&project);
    // The synth goes through a bus, so it has no stem of its own; both buses do.
    assert_eq!(strips.len(), project.tracks.len() - 1 + project.buses.len());
    let mut sum = vec![0.0_f32; mix.len()];
    for strip in strips {
        let stem = render_strip(&dry, &ctx, strip, frames).unwrap();
        assert!(peak_db(stem.iter().copied()) > -60.0, "{strip:?} is silent");
        for (total, sample) in sum.iter_mut().zip(&stem) {
            *total += sample;
        }
    }
    let difference = peak_db(sum.iter().zip(&mix).map(|(a, b)| a - b));
    assert!(
        difference < -90.0,
        "stems and mix differ by {difference} dBFS"
    );
    // The master processing is audible in the full mix, so leaving it out matters.
    let full = render_project(&project, &ctx, frames).unwrap();
    assert!(peak_db(full.iter().zip(&mix).map(|(a, b)| a - b)) > -40.0);
}

#[test]
fn a_range_is_the_same_frames_of_the_whole_render() {
    let project = project();
    let ctx = CompileContext::new(fixture());
    let whole = render_project(&project, &ctx, 100_000).unwrap();
    let range = render_range(&project, &ctx, MixerRef::Master, 30_000, 90_000).unwrap();
    assert_eq!(range.len(), 60_000 * 2);
    assert_eq!(range[..], whole[60_000..180_000]);
}
