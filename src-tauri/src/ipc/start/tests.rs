//! Templates, the recent list and self-contained copies.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use ow_ipc::{EditCommand, SamplerLoad, UiCommand};
use ow_model::{
    Clip, ClipContent, ClipId, Device, DeviceId, MediaId, MixerRef, Owned, Strip, TakeInfo, Track,
    TrackId, TrackKind, bundle,
};

use super::super::mvp::{CompilingTarget, command, edit};
use super::IpcState;

fn state(dir: &Path) -> IpcState {
    let state = IpcState::new();
    state.set_places(&dir.join("config"), &dir.join("data"));
    state
}

/// Every file under `dir` with its bytes.
fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(
                    path.strip_prefix(dir).unwrap().to_path_buf(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    found
}

/// A tone of its own for each `seed`, so each file is a media item of its own.
fn tone(path: &Path, seed: u16) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for n in 0..4_800_u32 {
        let v = (f64::from(n) * 0.01 * f64::from(seed)).sin() * 8_000.0;
        writer.write_sample(v as i16).unwrap();
    }
    writer.finalize().unwrap();
}

/// A MIDI track whose instrument is a device of `kind`.
fn add_instrument(state: &IpcState, target: &CompilingTarget, kind: &str) -> u64 {
    let ids = command(state, target, UiCommand::AllocIds { count: 2 });
    let (track, device) = (TrackId(ids[0]), DeviceId(ids[1]));
    edit(
        state,
        target,
        EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: kind.into(),
                    color: 0,
                    kind: TrackKind::Midi,
                    strip: Strip::default(),
                    instrument: Some(device),
                    input: None,
                    monitor: Default::default(),
                },
                clips: vec![],
                devices: vec![Device {
                    id: device,
                    kind: kind.into(),
                    name: kind.into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![],
                    sidechain: None,
                }],
                lanes: vec![],
            }),
        },
    );
    device.0
}

/// An audio track with a recorded take, a sampler and a drum machine, each with its own media.
fn build_song(state: &IpcState, target: &CompilingTarget, files: &Path) {
    for (name, seed) in [("take", 1), ("keys", 2), ("kick", 3)] {
        tone(&files.join(format!("{name}.wav")), seed);
    }
    let media = state
        .media_import(&files.join("take.wav"), target)
        .unwrap()
        .media;
    let ids = command(state, target, UiCommand::AllocIds { count: 2 });
    let (track, clip) = (TrackId(ids[0]), ClipId(ids[1]));
    edit(
        state,
        target,
        EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: "Voice".into(),
                    color: 0,
                    kind: TrackKind::Audio,
                    strip: Strip::default(),
                    instrument: None,
                    input: None,
                    monitor: Default::default(),
                },
                clips: vec![Clip {
                    id: clip,
                    track,
                    name: "Take 1".into(),
                    start: 0.0,
                    length: 0.2,
                    muted: false,
                    content: ClipContent::Audio {
                        media: MediaId(media),
                        source_offset: 0,
                        gain_db: 0.0,
                        fade_in: 0.0,
                        fade_out: 0.0,
                        warp: None,
                    },
                    take: Some(TakeInfo {
                        group: clip.0,
                        index: 0,
                        active: true,
                    }),
                }],
                devices: vec![],
                lanes: vec![],
            }),
        },
    );
    let sampler = add_instrument(state, target, "builtin.sampler");
    let load = SamplerLoad::Sample {
        path: files.join("keys.wav").to_string_lossy().into_owned(),
        root_key: None,
        one_shot: false,
    };
    state.sampler_load(sampler, &load, target).unwrap();
    let drums = add_instrument(state, target, "builtin.drum");
    let load = SamplerLoad::Pad {
        pad: 0,
        path: files.join("kick.wav").to_string_lossy().into_owned(),
        one_shot: true,
    };
    state.sampler_load(drums, &load, target).unwrap();
    assert_eq!(state.snapshot().project.media_pool.len(), 3);
}

fn master_gain(mut settings: ow_model::StripSettings, gain_db: f64) -> EditCommand {
    settings.gain_db = gain_db;
    EditCommand::SetStripSettings {
        target: MixerRef::Master,
        settings,
    }
}

/// Opens `copy` after moving it elsewhere and checks that nothing is missing.
fn opens_elsewhere(copy: &Path, elsewhere: &Path) {
    let moved = elsewhere.join("moved.owave");
    fs::rename(copy, &moved).unwrap();
    let state = IpcState::new();
    let target = CompilingTarget::default();
    let snapshot = state.project_open(&moved, &target).unwrap();
    assert_eq!(snapshot.project.media_pool.len(), 3);
    assert!(
        snapshot.history.missing_media.is_empty(),
        "{:?}",
        snapshot.history.missing_media
    );
    assert_eq!(target.applied.borrow().last().unwrap(), &Vec::<u64>::new());
}

#[test]
fn consolidate_a_never_saved_project_into_a_copy_that_stands_alone() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    let state = state(dir.path());
    let target = CompilingTarget::default();
    build_song(&state, &target, &files);
    let written = state.project_consolidate(&dir.path().join("copy")).unwrap();
    assert!(written.ends_with("copy.owave"));
    assert_eq!(state.snapshot().project_path, None);
    // The temporary media folder goes with the project.
    state.project_new(&target).unwrap();
    fs::remove_dir_all(&files).unwrap();
    opens_elsewhere(Path::new(&written), dir.path());
}

#[test]
fn consolidate_leaves_the_source_bundle_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    let state = state(dir.path());
    let target = CompilingTarget::default();
    build_song(&state, &target, &files);
    let source = dir.path().join("source.owave");
    state.project_save(Some(&source), &target).unwrap();
    state.wait_for_peaks();
    // An edit that is not saved goes into the copy, not into the source.
    edit(
        &state,
        &target,
        master_gain(state.snapshot().project.master.settings, -3.0),
    );
    let before = contents(&source);
    let written = state
        .project_consolidate(&dir.path().join("copy.owave"))
        .unwrap();
    assert_eq!(contents(&source), before);
    assert_eq!(
        bundle::load(Path::new(&written))
            .unwrap()
            .master
            .settings
            .gain_db,
        -3.0
    );
    assert_eq!(bundle::load(&source).unwrap().master.settings.gain_db, 0.0);
    let snapshot = state.snapshot();
    assert!(snapshot.history.dirty);
    assert_eq!(
        snapshot.project_path.as_deref(),
        Some(source.to_str().unwrap())
    );

    for taken in [&source, &source.join("inside"), &PathBuf::from(&written)] {
        assert!(
            state.project_consolidate(taken).is_err(),
            "{}",
            taken.display()
        );
    }
    assert_eq!(contents(&source), before);
    state.project_new(&target).unwrap();
    fs::remove_dir_all(&source).unwrap();
    opens_elsewhere(Path::new(&written), dir.path());
}

#[test]
fn consolidate_fails_whole_when_media_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    let state = state(dir.path());
    let target = CompilingTarget::default();
    build_song(&state, &target, &files);
    let source = dir.path().join("source.owave");
    state.project_save(Some(&source), &target).unwrap();
    state.wait_for_peaks();
    let item = state
        .snapshot()
        .project
        .media_pool
        .values()
        .next()
        .unwrap()
        .path
        .clone();
    fs::remove_file(source.join(item)).unwrap();
    let dest = dir.path().join("copy.owave");
    let error = state.project_consolidate(&dest).unwrap_err();
    assert!(error.contains("could not copy"), "{error}");
    assert!(!dest.exists());
    assert!(!dir.path().join("copy.owave.copying").exists());
}

#[test]
fn templates_every_shipped_one_loads() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let target = CompilingTarget::default();
    let shipped = state.start_info().templates;
    assert!(shipped.iter().any(|t| t.id == "factory:empty"));
    assert!(shipped.len() >= 3 && shipped.iter().all(|t| t.factory));
    for template in shipped {
        let snapshot = state.template_new(&template.id, &target).unwrap();
        assert_eq!(snapshot.project_path, None, "{}", template.id);
        assert_eq!(snapshot.project.name, "Untitled");
        snapshot.project.validate().unwrap();
        let tracks = snapshot.project.tracks.len();
        assert_eq!(
            tracks == 0,
            template.id == "factory:empty",
            "{}",
            template.id
        );
    }
}

#[test]
fn templates_saved_from_a_project_start_new_ones_and_stay_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let files = dir.path().join("files");
    fs::create_dir(&files).unwrap();
    let state = state(dir.path());
    let target = CompilingTarget::default();
    build_song(&state, &target, &files);
    let original = state.snapshot().project;
    let id = state.template_save("My band").unwrap();
    assert_eq!(id, "user:My band");
    assert!(state.template_save("My band").is_err(), "never replaced");
    for bad in ["", "  ", "a/b", "..", "con:x", "x."] {
        assert!(state.template_save(bad).is_err(), "{bad:?}");
    }
    assert!(
        state
            .start_info()
            .templates
            .iter()
            .any(|t| t.id == id && !t.factory)
    );
    let stored = dir.path().join("data/templates/My band.owave");
    let before = contents(&stored);

    state.project_new(&target).unwrap();
    let snapshot = state.template_new(&id, &target).unwrap();
    // Unsaved: a plain save cannot write over the template.
    assert_eq!(snapshot.project_path, None);
    assert!(state.project_save(None, &target).is_err());
    assert_eq!(snapshot.project.tracks, original.tracks);
    assert_eq!(snapshot.project.devices, original.devices);
    assert!(snapshot.history.missing_media.is_empty());
    edit(
        &state,
        &target,
        master_gain(snapshot.project.master.settings, -6.0),
    );
    state
        .project_save(Some(&dir.path().join("new.owave")), &target)
        .unwrap();
    state.wait_for_peaks();
    // Peak files are built beside an opened bundle only, never inside the template.
    assert_eq!(contents(&stored), before);
}

#[test]
fn templates_that_are_damaged_give_an_error_and_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = state(dir.path());
    let target = CompilingTarget::default();
    state.template_new("factory:beat", &target).unwrap();
    let before = state.snapshot().project;
    let broken = dir.path().join("data/templates/Broken.owave");
    fs::create_dir_all(&broken).unwrap();
    for bytes in [&b"{ not json"[..], b"", b"{\"version\": 999999}"] {
        fs::write(broken.join(ow_model::PROJECT_FILE), bytes).unwrap();
        let error = state.template_new("user:Broken", &target).unwrap_err();
        assert!(error.contains("damaged"), "{error}");
    }
    for unknown in ["factory:nope", "user:../Broken", "nope", "user:Missing"] {
        assert!(state.template_new(unknown, &target).is_err(), "{unknown}");
    }
    assert_eq!(state.snapshot().project, before);
}

#[test]
fn recent_projects_are_newest_first_survive_a_restart_and_drop_gone_ones() {
    let dir = tempfile::tempdir().unwrap();
    let target = CompilingTarget::default();
    let names = |state: &IpcState| {
        state
            .start_info()
            .recent
            .into_iter()
            .map(|r| r.name)
            .collect::<Vec<_>>()
    };
    let first = state(dir.path());
    assert!(names(&first).is_empty());
    for name in ["a", "b", "c"] {
        first.project_new(&target).unwrap();
        first
            .project_save(Some(&dir.path().join(name)), &target)
            .unwrap();
    }
    assert_eq!(names(&first), ["c", "b", "a"]);
    first
        .project_open(&dir.path().join("a.owave"), &target)
        .unwrap();
    assert_eq!(names(&first), ["a", "c", "b"]);
    drop(first);

    let second = state(dir.path());
    assert_eq!(names(&second), ["a", "c", "b"]);
    fs::remove_dir_all(dir.path().join("c.owave")).unwrap();
    assert_eq!(names(&second), ["a", "b"]);
    let stored = fs::read_to_string(dir.path().join("config/recent.json")).unwrap();
    assert!(!stored.contains("c.owave"), "{stored}");
}
