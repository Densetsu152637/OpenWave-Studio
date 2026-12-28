//! Stage 23's export scopes and formats end to end through the control layer: `export_range`
//! (selection and loop range), stems, and `export_midi`.

use std::path::Path;
use std::sync::Arc;

use ow_ipc::{EditCommand, ExportFormat, ExportOptions, ExportScope, MixerRef, UiCommand};
use ow_model::time::{TempoMap, TempoPoint, TimeSignature, TimeSignatureMap};
use ow_model::{
    BeatRange, Clip, ClipContent, ClipId, Note, Owned, Strip, Track, TrackId, TrackKind, midi,
};
use ow_plugin_host::{PluginCache, ThreadExecutor, scan};

use super::IpcState;
use super::mvp::{CompilingTarget, command, edit};

const RATE: usize = 48_000;

/// A MIDI track with a synth and one clip of `notes` at `start`.
fn add_synth(
    state: &IpcState,
    target: &CompilingTarget,
    name: &str,
    start: f64,
    notes: &[(f64, u8)],
) -> ClipId {
    let ids = command(state, target, UiCommand::AllocIds { count: 3 });
    let (track, device, clip) = (TrackId(ids[0]), ow_model::DeviceId(ids[1]), ClipId(ids[2]));
    let index = state.snapshot().project.tracks.len();
    edit(
        state,
        target,
        EditCommand::InsertTrack {
            index,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: name.into(),
                    color: 0,
                    kind: TrackKind::Midi,
                    strip: Strip::default(),
                    instrument: Some(device),
                    input: None,
                    monitor: Default::default(),
                },
                clips: vec![Clip {
                    id: clip,
                    track,
                    name: name.into(),
                    start,
                    length: 4.0,
                    muted: false,
                    content: ClipContent::Midi {
                        notes: notes
                            .iter()
                            .map(|(start, key)| Note {
                                start: *start,
                                length: 0.5,
                                key: *key,
                                velocity: 101,
                            })
                            .collect(),
                        controllers: vec![],
                    },
                    take: None,
                }],
                devices: vec![ow_model::Device {
                    id: device,
                    kind: "builtin.synth".into(),
                    name: "Synth".into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![],
                    sidechain: None,
                }],
                lanes: vec![],
            }),
        },
    );
    clip
}

fn options(path: &Path, scope: ExportScope, range: Option<BeatRange>) -> ExportOptions {
    ExportOptions {
        path: path.to_string_lossy().into_owned(),
        normalize: None,
        format: ExportFormat::Wav32f,
        scope,
        range,
    }
}

fn read(path: &str) -> Vec<f32> {
    hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn export_range_of_a_selection_and_the_loop_has_exactly_the_chosen_frames() {
    let dir = tempfile::tempdir().unwrap();
    let state = IpcState::new();
    let target = CompilingTarget::default();
    add_synth(
        &state,
        &target,
        "Lead",
        0.0,
        &[(0.0, 60), (1.0, 64), (2.0, 67), (3.0, 72)],
    );
    let whole = state
        .export_mix(&options(
            &dir.path().join("all.wav"),
            ExportScope::Mix,
            None,
        ))
        .unwrap();
    // Four beats at 120 BPM and one second of tail.
    assert_eq!(
        (whole.frames as usize, whole.tail_frames as usize),
        (3 * RATE, RATE)
    );
    let all = read(&whole.path);

    // Beats 1 to 2.5 are frames 24 000 to 60 000.
    let range = Some(BeatRange {
        start: 1.0,
        end: 2.5,
    });
    let selection = state
        .export_mix(&options(
            &dir.path().join("sel"),
            ExportScope::Selection,
            range,
        ))
        .unwrap();
    assert!(selection.path.ends_with("sel.wav"));
    assert_eq!((selection.frames, selection.tail_frames), (36_000, 0));
    assert_eq!(read(&selection.path), all[48_000..120_000]);

    let out = dir.path().join("loop.wav");
    let error = state
        .export_mix(&options(&out, ExportScope::Loop, None))
        .unwrap_err();
    assert!(error.contains("loop"), "{error}");
    let mut settings = state.snapshot().project.settings;
    settings.loop_range = Some(BeatRange {
        start: 2.0,
        end: 3.0,
    });
    edit(&state, &target, EditCommand::SetSettings { settings });
    let looped = state
        .export_mix(&options(&out, ExportScope::Loop, None))
        .unwrap();
    assert_eq!((looped.frames, looped.tail_frames), (24_000, 0));
    assert_eq!(read(&looped.path), all[96_000..144_000]);

    for bad in [
        None,
        Some(BeatRange {
            start: 2.0,
            end: 2.0,
        }),
    ] {
        let file = dir.path().join("bad.wav");
        assert!(
            state
                .export_mix(&options(&file, ExportScope::Selection, bad))
                .is_err()
        );
        assert!(!file.exists());
    }
}

#[test]
fn export_stems_writes_one_file_per_strip_and_replaces_none() {
    let dir = tempfile::tempdir().unwrap();
    let state = IpcState::new();
    let target = CompilingTarget::default();
    add_synth(&state, &target, "Bass/low", 0.0, &[(0.0, 36)]);
    add_synth(&state, &target, "Lead", 0.0, &[(1.0, 72)]);
    let mut request = options(&dir.path().join("song.flac"), ExportScope::Stems, None);
    request.format = ExportFormat::Flac24;
    let result = state.export_mix(&request).unwrap();
    let names: Vec<_> = result
        .files
        .iter()
        .map(|f| {
            Path::new(f)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["song - 01 Bass_low.flac", "song - 02 Lead.flac"]);
    assert!(result.files.iter().all(|f| Path::new(f).is_file()));
    assert_eq!(result.path, result.files[0]);
    let before = std::fs::read(&result.files[1]).unwrap();
    let error = state.export_mix(&request).unwrap_err();
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(std::fs::read(&result.files[1]).unwrap(), before);
}

#[test]
fn export_stems_that_fail_part_way_leave_no_stem_behind() {
    let dir = tempfile::tempdir().unwrap();
    let state = IpcState::new();
    let target = CompilingTarget::default();
    add_synth(&state, &target, "Bass", 0.0, &[(0.0, 36)]);
    add_synth(&state, &target, "Lead", 0.0, &[(1.0, 72)]);
    // A directory where the second stem's temporary file goes makes writing it fail.
    std::fs::create_dir(dir.path().join("song - 02 Lead.wav.writing")).unwrap();
    let request = options(&dir.path().join("song.wav"), ExportScope::Stems, None);
    let error = state.export_mix(&request).unwrap_err();
    assert!(error.contains("could not write"), "{error}");
    assert!(!dir.path().join("song - 01 Bass.wav").exists());
}

#[test]
fn export_stems_refuses_an_integer_format_that_would_clip_a_stem() {
    let dir = tempfile::tempdir().unwrap();
    let state = IpcState::new();
    let target = CompilingTarget::default();
    add_synth(&state, &target, "Quiet", 0.0, &[(0.0, 60)]);
    add_synth(&state, &target, "Loud", 0.0, &[(0.0, 60)]);
    let track = state.snapshot().project.tracks[1].clone();
    let mut settings = track.strip.settings;
    settings.gain_db = 24.0;
    edit(
        &state,
        &target,
        EditCommand::SetStripSettings {
            target: MixerRef::Track(track.id),
            settings,
        },
    );
    let mut request = options(&dir.path().join("song.wav"), ExportScope::Stems, None);
    request.format = ExportFormat::Wav24;
    let error = state.export_mix(&request).unwrap_err();
    assert!(
        error.contains("Loud") && error.contains("32-bit float"),
        "{error}"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    request.format = ExportFormat::Wav32f;
    assert_eq!(state.export_mix(&request).unwrap().files.len(), 2);
}

// A plugin keeps its tail (a reverb, a delay) from one render to the next, so the mix and every
// stem need instances of their own.
#[test]
fn export_stems_renders_each_file_with_its_own_plugin_instances() {
    let cache = PluginCache::new(Arc::new(ThreadExecutor::new()));
    cache
        .directory()
        .set(scan::scan_in_process(&ow_plugin_fixtures::gain_path()).expect("scan the fixture"));
    let dir = tempfile::tempdir().unwrap();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let kind = format!("clap:{}", ow_plugin_fixtures::GAIN_ID);
    for (index, name) in ["Vocals", "Keys"].into_iter().enumerate() {
        let ids = command(&state, &target, UiCommand::AllocIds { count: 2 });
        let (track, device) = (TrackId(ids[0]), ow_model::DeviceId(ids[1]));
        edit(
            &state,
            &target,
            EditCommand::InsertTrack {
                index,
                bundle: Box::new(Owned {
                    item: Track {
                        id: track,
                        name: name.into(),
                        color: 0,
                        kind: TrackKind::Audio,
                        strip: Strip {
                            inserts: vec![device],
                            ..Strip::default()
                        },
                        instrument: None,
                        input: None,
                        monitor: Default::default(),
                    },
                    clips: vec![],
                    devices: vec![ow_model::Device {
                        id: device,
                        kind: kind.clone(),
                        name: kind.clone(),
                        enabled: true,
                        params: Default::default(),
                        state: vec![],
                        sidechain: None,
                    }],
                    lanes: vec![],
                }),
            },
        );
    }
    let before = cache.instances_created();
    let request = options(&dir.path().join("song.wav"), ExportScope::Stems, None);
    assert_eq!(state.export_mix(&request).unwrap().files.len(), 2);
    // Two plugins, each made anew for the mix and for both stems.
    assert_eq!(cache.instances_created() - before, 6);
}

/// The notes of each track of the file, the tempo changes and the time signature.
fn reimport(path: &Path) -> midi::ImportedMidi {
    midi::import(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn export_midi_of_a_clip_and_of_the_project_reimports_the_same_music() {
    let dir = tempfile::tempdir().unwrap();
    let state = IpcState::new();
    let target = CompilingTarget::default();
    let point = |beat, bpm| TempoPoint {
        beat,
        bpm,
        ramp: false,
    };
    edit(
        &state,
        &target,
        EditCommand::SetTempoMap {
            tempo_map: TempoMap::new(vec![point(0.0, 96.0), point(4.0, 150.0)]).unwrap(),
        },
    );
    edit(
        &state,
        &target,
        EditCommand::SetTimeSignatureMap {
            map: TimeSignatureMap::new(vec![(0, TimeSignature::new(7, 8).unwrap())]).unwrap(),
        },
    );
    let first = add_synth(&state, &target, "Keys", 0.0, &[(0.0, 60), (1.5, 67)]);
    add_synth(&state, &target, "Bass", 4.0, &[(0.0, 40), (2.0, 43)]);

    let one = dir.path().join("clip.mid");
    state.midi_export(&one, &[first.0], &[], false).unwrap();
    let file = reimport(&one);
    assert_eq!(file.tracks.len(), 1);
    let notes = |track: &midi::ImportedTrack| {
        track
            .notes
            .iter()
            .map(|n| (n.start, n.length, n.key, n.velocity))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        notes(&file.tracks[0]),
        [(0.0, 0.5, 60, 101), (1.5, 0.5, 67, 101)]
    );
    assert_eq!(file.time_signature, Some((7, 8)));
    assert_eq!(file.tempo.len(), 2);
    for (read, set) in file.tempo.iter().zip([(0.0, 96.0), (4.0, 150.0)]) {
        assert_eq!(read.0, set.0);
        assert!((read.1 - set.1).abs() < 0.001, "{read:?}");
    }

    let all = dir.path().join("song.mid");
    state.midi_export(&all, &[], &[], false).unwrap();
    let file = reimport(&all);
    assert_eq!(file.tracks.len(), 2);
    assert_eq!(
        notes(&file.tracks[0]),
        [(0.0, 0.5, 60, 101), (1.5, 0.5, 67, 101)]
    );
    assert_eq!(
        notes(&file.tracks[1]),
        [(4.0, 0.5, 40, 101), (6.0, 0.5, 43, 101)]
    );
    assert_eq!(file.tracks[1].name, "Bass");
    assert_eq!(file.time_signature, Some((7, 8)));
}
