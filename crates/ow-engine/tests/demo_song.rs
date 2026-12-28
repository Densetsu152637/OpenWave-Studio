//! The demo song renders the same through the live engine and through offline export. The
//! fixture `fixtures/demo_song.owave` holds a built-in synth track, a drum machine pattern, a
//! recorded audio clip, several effects, a bus with a sidechained compressor and an automation
//! lane. Run with `cargo test -p ow-engine --test demo_song`.

use std::path::PathBuf;
use std::sync::Arc;

use ow_engine::export::{export_frames, render_project};
use ow_engine::{CompileContext, Engine, EngineConfig, TransportCommand};
use ow_io::mock::{MockBackend, MockConfig, MockDrive, MockMidiBackend};
use ow_io::{AudioBackend, AudioSelection, BackendRegistry, MidiBackend, StreamRequest};
use ow_model::{ClipContent, MixerRef, Project, TrackKind, bundle};

const BUFFER: usize = 128;
/// Callbacks run before Play.
const SETTLE: usize = 400;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demo_song.owave")
}

/// The interleaved output of the live engine playing `project` from the start: the mock backend's
/// callback runs by hand at 128 frames.
fn live(project: &Project, frames: usize) -> Vec<f32> {
    let callbacks = frames.div_ceil(BUFFER) + 1;
    let backend = MockBackend::new(MockConfig {
        drive: MockDrive::Manual,
        buffer_frames: BUFFER as u32,
        input_channels: 0,
        capture_frames: (SETTLE + callbacks) * BUFFER,
        ..MockConfig::default()
    });
    let handle = backend.handle();
    let registry = BackendRegistry::with(vec![Arc::new(backend) as Arc<dyn AudioBackend>]);
    let config = EngineConfig {
        audio: AudioSelection {
            backend: "mock".into(),
            request: StreamRequest::default(),
        },
        ..EngineConfig::default()
    };
    let midi: Arc<dyn MidiBackend> = Arc::new(MockMidiBackend::new([] as [&str; 0]));
    let engine = Engine::with_backends(registry, midi, config);
    let swap = engine
        .set_project(project.clone(), CompileContext::new(fixture()))
        .unwrap();
    assert!(swap.applied);
    // The plan swaps in and the stream's start fade ends while the transport is stopped.
    handle.run_callbacks(SETTLE).unwrap();
    // Play takes effect at the start of the next callback.
    assert!(engine.send_transport(TransportCommand::Play));
    handle.run_callbacks(callbacks).unwrap();
    let mut out = handle.captured().split_off(SETTLE * BUFFER * 2);
    out.truncate(frames * 2);
    out
}

fn peak_db(signal: impl Iterator<Item = f32>) -> f32 {
    20.0 * signal.fold(0.0_f32, |m, s| m.max(s.abs())).log10()
}

#[test]
fn the_fixture_holds_what_the_demo_song_promises() {
    let project = bundle::load(&fixture()).unwrap();
    let device = |id| &project.devices[&id];
    assert!(
        project.tracks.iter().any(|t| t.kind == TrackKind::Midi
            && t.instrument
                .is_some_and(|i| device(i).kind == "builtin.synth")),
        "a built-in synth track"
    );
    assert!(
        project.clips.values().any(|clip| {
            matches!(clip.content, ClipContent::Pattern { .. })
                && project.tracks.iter().any(|t| {
                    t.id == clip.track
                        && t.instrument.is_some_and(|i| {
                            ["builtin.drum", "builtin.sampler"].contains(&device(i).kind.as_str())
                        })
                })
        }),
        "a sampler or drum pattern instance"
    );
    assert!(
        project.clips.values().any(|clip| {
            clip.take.is_some() && matches!(clip.content, ClipContent::Audio { .. })
        }),
        "a recorded audio clip"
    );
    let effects = project
        .tracks
        .iter()
        .map(|t| &t.strip)
        .chain(project.buses.iter().map(|b| &b.strip))
        .flat_map(|strip| strip.inserts.iter())
        .filter(|id| device(**id).enabled)
        .count();
    assert!(effects >= 2, "at least two effects, found {effects}");
    assert!(
        project
            .buses
            .iter()
            .any(|bus| bus.strip.inserts.iter().any(|id| {
                device(*id).kind == "builtin.compressor" && device(*id).sidechain.is_some()
            })),
        "a bus with a sidechained compressor"
    );
    assert!(
        project
            .automation
            .values()
            .any(|lane| lane.enabled && lane.points.len() >= 2),
        "an automation lane"
    );
    assert!(project.strip(MixerRef::Master).is_some());
}

#[test]
fn the_live_engine_plays_what_the_offline_export_renders() {
    let project = bundle::load(&fixture()).unwrap();
    let frames = usize::try_from(export_frames(&project)).unwrap();
    let ctx = CompileContext::new(fixture());
    let offline = render_project(&project, &ctx, frames).unwrap();
    let realtime = live(&project, frames);
    assert_eq!(offline.len(), realtime.len());
    let level = peak_db(offline.iter().copied());
    assert!(level > -40.0, "the mix peaks at {level} dBFS");
    let difference = peak_db(offline.iter().zip(&realtime).map(|(a, b)| a - b));
    assert!(
        difference < -90.0,
        "live and export differ by {difference} dBFS"
    );
}
