//! A MIDI track playing a `builtin.sampler` over two sine samples, for the sampler tests.

#![allow(dead_code)]

use std::path::Path;

use ow_media::sampler::{STATE_FORMAT, STATE_VERSION, SampleRef, SamplerSource, SamplerState};
use ow_model::{
    Clip, ClipContent, Device, DeviceId, EditCommand, Editor, MediaId, MediaItem, Note, Owned,
    Project, StateChunk, Strip, Track, TrackKind,
};
use ow_plugin_host::encode_state;

pub const RATE: u32 = 48_000;
/// At the default 120 BPM one beat is half a second.
pub const BEAT: usize = 24_000;

/// Writes a one-second 32-bit float sine at `hz` (a bundle media file) to `path`.
pub fn write_sine(path: &Path, hz: f64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for n in 0..RATE {
        let v = (std::f64::consts::TAU * hz * f64::from(n) / f64::from(RATE)).sin() * 0.5;
        writer.write_sample(v as f32).unwrap();
    }
    writer.finalize().unwrap();
}

/// The `builtin.sampler` chunk of `sfz` over `samples` (SFZ path, media id).
pub fn chunk(sfz: &str, samples: &[(&str, u64)]) -> StateChunk {
    let state = SamplerState {
        version: STATE_VERSION,
        name: "test".into(),
        source: SamplerSource::Sfz {
            path: "test.sfz".into(),
        },
        sfz: sfz.into(),
        samples: samples
            .iter()
            .map(|(path, media)| SampleRef {
                path: (*path).into(),
                media: *media,
                name: (*path).into(),
                loop_points: None,
                source_rate: None,
            })
            .collect(),
        missing: vec![],
        warnings: vec![],
        summary: ow_media::sampler::summarize(sfz, |_| true),
    };
    StateChunk {
        format: STATE_FORMAT.into(),
        data: encode_state(&state.to_bytes()),
    }
}

pub struct Setup {
    pub project: Project,
    pub device: DeviceId,
    pub media: [MediaId; 2],
}

/// A MIDI track with a sampler: media 1 is a 440 Hz sine at key 69 over keys 0 to 89, media 2 a
/// 330 Hz sine at key 90 over keys 90 to 127. `notes` play in one clip from beat 0.
pub fn setup(root: &Path, notes: &[(f64, u8)]) -> Setup {
    let mut editor = Editor::new(Project::new("sampler"));
    let track = editor.alloc_id::<ow_model::TrackId>().unwrap();
    let device = editor.alloc_id::<DeviceId>().unwrap();
    let clip = editor.alloc_id::<ow_model::ClipId>().unwrap();
    let media = [
        editor.alloc_id::<MediaId>().unwrap(),
        editor.alloc_id::<MediaId>().unwrap(),
    ];
    for (id, (hash, hz)) in media.iter().zip([("aaa1", 440.0), ("bbb2", 330.0)]) {
        let path = format!("audio/{hash}.wav");
        write_sine(&root.join(&path), hz);
        editor
            .apply(EditCommand::AddMedia {
                item: MediaItem {
                    id: *id,
                    name: hash.into(),
                    path,
                    hash: hash.into(),
                    sample_rate: RATE,
                    channels: 1,
                    frames: u64::from(RATE),
                    tempo: None,
                    key: None,
                },
            })
            .unwrap();
    }
    let sfz = "<region> sample=low.wav lokey=0 hikey=89 pitch_keycenter=69\n\
               <region> sample=high.wav lokey=90 hikey=127 pitch_keycenter=90";
    let notes = notes
        .iter()
        .map(|(start, key)| Note {
            start: *start,
            length: 1.0,
            key: *key,
            velocity: 127,
        })
        .collect();
    editor
        .apply(EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: "Sampler".into(),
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
                    name: "notes".into(),
                    start: 0.0,
                    length: 16.0,
                    muted: false,
                    content: ClipContent::Midi {
                        notes,
                        controllers: vec![],
                    },
                    take: None,
                }],
                devices: vec![Device {
                    id: device,
                    kind: "builtin.sampler".into(),
                    name: "Sampler".into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![chunk(
                        sfz,
                        &[("low.wav", media[0].0), ("high.wav", media[1].0)],
                    )],
                    sidechain: None,
                }],
                lanes: vec![],
            }),
        })
        .unwrap();
    Setup {
        project: editor.project().clone(),
        device,
        media,
    }
}

/// The `builtin.sampler` chunk of a drum machine whose pads `pads` (pad, media id) each play
/// that media one-shot.
pub fn drum_chunk(pads: &[(u8, u64)]) -> StateChunk {
    let mut state: Option<SamplerState> = None;
    for (pad, media) in pads {
        let path = ow_media::sampler::pad_sample_path(*pad, "hit.wav");
        let sample = SampleRef {
            path: path.clone(),
            media: *media,
            name: path,
            loop_points: None,
            source_rate: None,
        };
        state = Some(ow_media::sampler::set_pad(
            state.as_ref(),
            *pad,
            sample,
            true,
        ));
    }
    StateChunk {
        format: STATE_FORMAT.into(),
        data: encode_state(&state.expect("at least one pad").to_bytes()),
    }
}

pub struct DrumSetup {
    pub project: Project,
    pub track: ow_model::TrackId,
    pub device: DeviceId,
    pub pattern: ow_model::PatternId,
    pub clips: [ow_model::ClipId; 2],
}

/// A MIDI track with a drum machine (pad 1: the 440 Hz sine, pad 3: the 330 Hz sine) playing
/// two instances of `pattern` (its id is replaced): beats 0 to 4 and 8 to 12.
pub fn drum_setup(root: &Path, pattern: ow_model::Pattern) -> DrumSetup {
    let mut editor = Editor::new(Project::new("drums"));
    let track = editor.alloc_id::<ow_model::TrackId>().unwrap();
    let device = editor.alloc_id::<DeviceId>().unwrap();
    let pattern_id = editor.alloc_id::<ow_model::PatternId>().unwrap();
    let clips = [
        editor.alloc_id::<ow_model::ClipId>().unwrap(),
        editor.alloc_id::<ow_model::ClipId>().unwrap(),
    ];
    let media = [
        editor.alloc_id::<MediaId>().unwrap(),
        editor.alloc_id::<MediaId>().unwrap(),
    ];
    for (id, (hash, hz)) in media.iter().zip([("ddd1", 440.0), ("eee2", 330.0)]) {
        let path = format!("audio/{hash}.wav");
        write_sine(&root.join(&path), hz);
        editor
            .apply(EditCommand::AddMedia {
                item: MediaItem {
                    id: *id,
                    name: hash.into(),
                    path,
                    hash: hash.into(),
                    sample_rate: RATE,
                    channels: 1,
                    frames: u64::from(RATE),
                    tempo: None,
                    key: None,
                },
            })
            .unwrap();
    }
    editor
        .apply(EditCommand::AddPattern {
            pattern: ow_model::Pattern {
                id: pattern_id,
                ..pattern
            },
        })
        .unwrap();
    let instance = |id, start| Clip {
        id,
        track,
        name: "Beat".into(),
        start,
        length: 4.0,
        muted: false,
        content: ClipContent::Pattern {
            pattern: pattern_id,
        },
        take: None,
    };
    editor
        .apply(EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: "Drums".into(),
                    color: 0,
                    kind: TrackKind::Midi,
                    strip: Strip::default(),
                    instrument: Some(device),
                    input: None,
                    monitor: Default::default(),
                },
                clips: vec![instance(clips[0], 0.0), instance(clips[1], 8.0)],
                devices: vec![Device {
                    id: device,
                    kind: "builtin.drum".into(),
                    name: "Drums".into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![drum_chunk(&[(0, media[0].0), (2, media[1].0)])],
                    sidechain: None,
                }],
                lanes: vec![],
            }),
        })
        .unwrap();
    DrumSetup {
        project: editor.project().clone(),
        track,
        device,
        pattern: pattern_id,
        clips,
    }
}
