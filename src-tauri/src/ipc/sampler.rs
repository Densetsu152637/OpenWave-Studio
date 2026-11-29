//! Loading programs into sampler devices (`sampler_load`).
//!
//! A sampler (a device whose `DeviceInfo::programs` is set, `builtin.sampler`) plays what its
//! `builtin.sampler` state chunk describes ([`ow_media::sampler::SamplerState`]): SFZ text and,
//! for each sample it names, a media pool item. Loading imports the samples into the media pool
//! exactly like `media_import` (decoded, converted to the project rate, stored by content hash in
//! the bundle's `audio/`), so the project stays portable, and writes the chunk with one
//! `set_device_state` edit; media and state together are one undo step. The engine builds the
//! program while it compiles (see `ow_engine::sampler`).
//!
//! Decoding and file reads happen here, on the blocking pool, without the control lock; only
//! registering the media and the edit take it. A sample the SFZ names that cannot be found or
//! imported is reported in the answer and its zones are silent; the load still succeeds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ow_dsp::instruments::sampler::sfz;
use ow_ipc::{EditCommand, SamplerLoad, SamplerLoadReply, UiCommand};
use ow_media::import::Imported;
use ow_media::peaks::Pyramid;
use ow_media::sampler::{
    MAX_SFZ_BYTES, STATE_FORMAT, STATE_VERSION, SampleRef, SamplerSource, SamplerState,
    read_wav_sampler_info, scale_loop, single_sample_sfz, summarize,
};
use ow_model::{DeviceId, MediaId, MediaItem, StateChunk};
use ow_plugin_host::encode_state;
use tauri::{AppHandle, Manager};

use super::control::PlanTarget;
use super::media::{display_name, import_into};
use super::project::peak_path;
use super::{IpcState, blocking, lock};
use crate::engine::EngineState;

/// Most distinct samples one SFZ load imports.
pub const MAX_SAMPLES: usize = 2048;

/// What a load found before anything is registered.
struct Prepared {
    name: String,
    source: SamplerSource,
    sfz: String,
    /// The SFZ path of each sample, its import and the loop stored in its file.
    files: Vec<(String, Imported, Option<[u64; 2]>)>,
    missing: Vec<String>,
    warnings: Vec<String>,
}

/// The file's root key and loop (scaled to `rate`, the rate the import stores it at).
fn file_info(path: &Path, rate: u32) -> (Option<u8>, Option<[u64; 2]>) {
    match read_wav_sampler_info(path) {
        Some(info) => (
            info.root_key,
            info.loop_points
                .map(|points| scale_loop(points, info.sample_rate, rate)),
        ),
        None => (None, None),
    }
}

fn stem(path: &Path) -> String {
    display_name(
        &path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned()),
    )
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "sample".into(), |s| s.to_string_lossy().into_owned())
}

/// Reads the SFZ at `path` and imports every sample it names (relative to the file's folder).
fn prepare_sfz(root: &Path, rate: u32, path: &Path) -> Result<Prepared, String> {
    let size = std::fs::metadata(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?
        .len();
    if size > MAX_SFZ_BYTES {
        return Err(format!(
            "{} is larger than the {} MiB limit for SFZ files",
            path.display(),
            MAX_SFZ_BYTES >> 20
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let map = sfz::parse(&text);
    let mut warnings: Vec<String> = map.warnings.iter().map(ToString::to_string).collect();
    let folder = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    let mut files = Vec::new();
    let mut missing = Vec::new();
    let paths = map.sample_paths();
    if paths.len() > MAX_SAMPLES {
        return Err(format!(
            "{} names {} samples; at most {MAX_SAMPLES} are supported",
            path.display(),
            paths.len()
        ));
    }
    for sample in paths {
        // SFZ files written on Windows use backslashes.
        let file = folder.join(sample.replace('\\', "/"));
        if !file.is_file() {
            warnings.push(format!(
                "sample `{sample}` was not found next to the SFZ file"
            ));
            missing.push(sample.to_owned());
            continue;
        }
        match import_into(root, &file, rate) {
            Ok(imported) => {
                let (_, loop_points) = file_info(&file, rate);
                files.push((sample.to_owned(), imported, loop_points));
            }
            Err(error) => {
                warnings.push(error);
                missing.push(sample.to_owned());
            }
        }
    }
    Ok(Prepared {
        name: stem(path),
        source: SamplerSource::Sfz {
            path: path.to_string_lossy().into_owned(),
        },
        sfz: text,
        files,
        missing,
        warnings,
    })
}

/// Imports one sample and maps it across the keyboard.
fn prepare_sample(
    root: &Path,
    rate: u32,
    path: &Path,
    root_key: Option<u8>,
    one_shot: bool,
) -> Result<Prepared, String> {
    if root_key.is_some_and(|key| key > 127) {
        return Err("root_key must be 0 to 127".into());
    }
    let imported = import_into(root, path, rate)?;
    let (stored_key, loop_points) = file_info(path, rate);
    let key = root_key.or(stored_key).unwrap_or(60);
    // The SFZ value runs to the next opcode: keep the key free of what could end it early.
    let name = file_name(path);
    let safe = !name.contains(['=', '<', '>', '\n', '\r', '\\', '/']) && !name.starts_with('*');
    let sample = if safe { name } else { "sample.wav".into() };
    Ok(Prepared {
        name: stem(path),
        source: SamplerSource::Sample {
            root_key: key,
            one_shot,
        },
        sfz: single_sample_sfz(&sample, key, one_shot),
        files: vec![(sample, imported, loop_points)],
        missing: vec![],
        warnings: vec![],
    })
}

impl IpcState {
    /// Loads an SFZ file or a single sample into sampler `device`, or clears it (see
    /// [`SamplerLoad`]). One undo step; fails only when the device is not a sampler, the file
    /// cannot be read, or the single sample cannot be imported.
    pub fn sampler_load(
        &self,
        device: u64,
        load: &SamplerLoad,
        target: &dyn PlanTarget,
    ) -> Result<SamplerLoadReply, String> {
        let id = DeviceId(device);
        let (root, rate) = {
            let mut control = lock(&self.control);
            let kind = control
                .session()
                .project()
                .devices
                .get(&id)
                .map(|d| d.kind.clone())
                .ok_or_else(|| format!("device {device} does not exist"))?;
            if !ow_dsp::find(&kind).is_some_and(|info| info.programs) {
                return Err(format!(
                    "device {device} ({kind}) does not play sample programs; use a builtin.sampler"
                ));
            }
            (
                control.media_root_for_import()?,
                control.session().project().settings.sample_rate,
            )
        };
        let prepared = match load {
            SamplerLoad::Clear => None,
            SamplerLoad::Sfz { path } => Some(prepare_sfz(&root, rate, Path::new(path))?),
            SamplerLoad::Sample {
                path,
                root_key,
                one_shot,
            } => Some(prepare_sample(
                &root,
                rate,
                Path::new(path),
                *root_key,
                *one_shot,
            )?),
        };

        let mut control = lock(&self.control);
        if control.media_root_for_import()? != root
            || control.session().project().settings.sample_rate != rate
        {
            return Err("the project changed while the samples were imported; load again".into());
        }
        let existing = control
            .session()
            .project()
            .devices
            .get(&id)
            .ok_or_else(|| format!("device {device} does not exist"))?
            .state
            .clone();
        let mut state: Vec<StateChunk> = existing
            .into_iter()
            .filter(|chunk| chunk.format != STATE_FORMAT)
            .collect();
        let mut commands = Vec::new();
        let reply = match prepared {
            None => SamplerLoadReply {
                name: String::new(),
                zones: 0,
                samples: 0,
                keys: None,
                missing: vec![],
                warnings: vec![],
            },
            Some(prepared) => {
                // Media the pool already has (same content at the same rate) is reused; the
                // rest gets new ids.
                let pool: BTreeMap<String, MediaId> = control
                    .session()
                    .project()
                    .media_pool
                    .values()
                    .map(|item| (item.path.clone(), item.id))
                    .collect();
                let mut fresh: Vec<&Imported> = Vec::new();
                for (_, imported, _) in &prepared.files {
                    if !pool.contains_key(&imported.path)
                        && !fresh.iter().any(|i| i.path == imported.path)
                    {
                        fresh.push(imported);
                    }
                }
                let ids = if fresh.is_empty() {
                    Vec::new()
                } else {
                    control
                        .command(
                            UiCommand::AllocIds {
                                count: fresh.len() as u32,
                            },
                            target,
                        )?
                        .ids
                };
                if ids.len() != fresh.len() {
                    return Err("no media ids were reserved".into());
                }
                let mut media: BTreeMap<String, MediaId> = pool;
                for (imported, raw) in fresh.iter().zip(&ids) {
                    let item = MediaId(*raw);
                    let owpk = peak_path(&root, &imported.hash);
                    if !owpk.exists() {
                        Pyramid::from_wav(&root.join(&imported.path))
                            .and_then(|pyramid| pyramid.write(&owpk))
                            .map_err(|error| format!("could not build the waveform: {error}"))?;
                    }
                    self.peaks.register(item.0, owpk);
                    commands.push(EditCommand::AddMedia {
                        item: MediaItem {
                            id: item,
                            name: display_name(&imported.name),
                            path: imported.path.clone(),
                            hash: imported.hash.clone(),
                            sample_rate: imported.sample_rate,
                            channels: imported.channels,
                            frames: imported.frames,
                            tempo: None,
                            key: None,
                        },
                    });
                    media.insert(imported.path.clone(), item);
                }
                let samples: Vec<SampleRef> = prepared
                    .files
                    .iter()
                    .filter_map(|(path, imported, loop_points)| {
                        Some(SampleRef {
                            path: path.clone(),
                            media: media.get(&imported.path)?.0,
                            name: display_name(&imported.name),
                            loop_points: *loop_points,
                        })
                    })
                    .collect();
                let summary = summarize(&prepared.sfz);
                let saved = SamplerState {
                    version: STATE_VERSION,
                    name: prepared.name.clone(),
                    source: prepared.source,
                    sfz: prepared.sfz,
                    samples,
                    missing: prepared.missing.clone(),
                    warnings: prepared.warnings.clone(),
                    summary: summary.clone(),
                };
                state.push(StateChunk {
                    format: STATE_FORMAT.into(),
                    data: encode_state(&saved.to_bytes()),
                });
                SamplerLoadReply {
                    name: prepared.name,
                    zones: summary.zones as u32,
                    samples: saved.samples.len() as u32,
                    keys: summary.keys,
                    missing: prepared.missing,
                    warnings: prepared.warnings,
                }
            }
        };
        commands.push(EditCommand::SetDeviceState { device: id, state });
        control.command(
            UiCommand::Edit {
                edit: EditCommand::Batch { commands },
            },
            target,
        )?;
        Ok(reply)
    }
}

/// Loads an SFZ file or a single sample into a sampler device, or clears it (one undo step).
#[tauri::command]
pub async fn sampler_load(
    app: AppHandle,
    device: u64,
    load: SamplerLoad,
) -> Result<SamplerLoadReply, String> {
    blocking(move || {
        let engine = app.state::<EngineState>();
        app.state::<IpcState>()
            .sampler_load(device, &load, engine.engine())
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ow_engine::CompileContext;
    use ow_ipc::{EditCommand, SamplerLoad, UiCommand};
    use ow_media::sampler::{STATE_FORMAT, SamplerSource, SamplerState};
    use ow_model::{Device, DeviceId, MediaId, Owned, Strip, Track, TrackId, TrackKind};
    use ow_plugin_host::decode_state;

    use super::super::mvp::CompilingTarget;
    use super::super::{IpcState, lock};

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/ow-media/tests/fixtures/sampler/tones.sfz")
    }

    /// A MIDI track with a device of `kind`; answers the device id.
    fn add_track(state: &IpcState, target: &CompilingTarget, kind: &str) -> u64 {
        let mut control = lock(&state.control);
        let ids = control
            .command(UiCommand::AllocIds { count: 2 }, target)
            .unwrap()
            .ids;
        let (track, device) = (TrackId(ids[0]), DeviceId(ids[1]));
        let bundle = Owned {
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
            clips: vec![],
            devices: vec![Device {
                id: device,
                kind: kind.into(),
                name: "Sampler".into(),
                enabled: true,
                params: Default::default(),
                state: vec![],
                sidechain: None,
            }],
            lanes: vec![],
        };
        let edit = EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(bundle),
        };
        control.command(UiCommand::Edit { edit }, target).unwrap();
        device.0
    }

    fn saved_state(state: &IpcState, device: u64) -> Option<SamplerState> {
        let control = lock(&state.control);
        let chunk = control.session().project().devices[&DeviceId(device)]
            .state
            .iter()
            .find(|c| c.format == STATE_FORMAT)?
            .clone();
        SamplerState::from_bytes(&decode_state(&chunk.data)?)
    }

    fn sfz_load() -> SamplerLoad {
        SamplerLoad::Sfz {
            path: fixture().to_string_lossy().into_owned(),
        }
    }

    #[test]
    fn sampler_load_imports_the_sfz_samples_as_one_undo_step() {
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let device = add_track(&state, &target, "builtin.sampler");
        let reply = state.sampler_load(device, &sfz_load(), &target).unwrap();
        assert_eq!(
            (reply.name.as_str(), reply.zones, reply.samples),
            ("tones", 4, 3)
        );
        assert_eq!(reply.keys, Some([0, 127]));
        assert_eq!(reply.missing, ["samples/not_here.wav"]);
        assert_eq!(reply.warnings.len(), 1, "{:?}", reply.warnings);
        let saved = saved_state(&state, device).unwrap();
        // The tones' loops come from their `smpl` chunks (48 kHz files into a 48 kHz project).
        let low = saved
            .samples
            .iter()
            .find(|s| s.path.ends_with("tone_low.wav"))
            .unwrap();
        assert_eq!(low.loop_points, Some([4800, 4800 + 192 * 225 - 1]));
        assert_eq!(lock(&state.control).session().project().media_pool.len(), 3);
        // Loading the same file again reuses the media.
        state.sampler_load(device, &sfz_load(), &target).unwrap();
        assert_eq!(lock(&state.control).session().project().media_pool.len(), 3);
        // Two undos: the second load, then the first (media and program together).
        let mut control = lock(&state.control);
        control.command(UiCommand::Undo, &target).unwrap();
        control.command(UiCommand::Undo, &target).unwrap();
        assert!(control.session().project().media_pool.is_empty());
        drop(control);
        assert!(saved_state(&state, device).is_none());
    }

    #[test]
    fn sampler_program_survives_save_and_reopen_and_missing_samples_are_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let device = add_track(&state, &target, "builtin.sampler");
        state.sampler_load(device, &sfz_load(), &target).unwrap();
        let bundle = dir.path().join("song.owave");
        state.project_save(Some(&bundle), &target).unwrap();
        let before = saved_state(&state, device).unwrap();

        // Reopened in a fresh state: the same program, built from the bundle's own files.
        let reopened = IpcState::new();
        let target = CompilingTarget::default();
        reopened.project_open(&bundle, &target).unwrap();
        assert_eq!(saved_state(&reopened, device).unwrap(), before);
        let project = lock(&reopened.control).session().project().clone();
        let ctx = CompileContext::new(&bundle);
        let compiled = ow_engine::compile_project(&project, &ctx, 48_000, 512).unwrap();
        assert!(compiled.missing_media.is_empty());
        let report = ctx.programs.report(DeviceId(device)).unwrap();
        assert_eq!(report.zones, 3, "{:?}", report.warnings);

        // A sample file gone from the bundle: the project still opens, the media is reported.
        let low = before
            .samples
            .iter()
            .find(|s| s.path.ends_with("tone_low.wav"))
            .unwrap();
        let item = project.media_pool[&MediaId(low.media)].clone();
        std::fs::remove_file(bundle.join(&item.path)).unwrap();
        let third = IpcState::new();
        let target = CompilingTarget::default();
        let snapshot = third.project_open(&bundle, &target).unwrap();
        assert_eq!(snapshot.history.missing_media, [item.id.0]);
        assert!(saved_state(&third, device).is_some());
    }

    #[test]
    fn sampler_load_sample_maps_one_file_and_clear_removes_it() {
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let device = add_track(&state, &target, "builtin.sampler");
        let wav = fixture().with_file_name("samples").join("tone_high.wav");
        let load = SamplerLoad::Sample {
            path: wav.to_string_lossy().into_owned(),
            root_key: None,
            one_shot: true,
        };
        let reply = state.sampler_load(device, &load, &target).unwrap();
        assert_eq!(
            (reply.zones, reply.samples, reply.keys),
            (1, 1, Some([0, 127]))
        );
        // The root key comes from the file's `smpl` chunk.
        let saved = saved_state(&state, device).unwrap();
        assert_eq!(
            saved.source,
            SamplerSource::Sample {
                root_key: 71,
                one_shot: true
            }
        );
        state
            .sampler_load(device, &SamplerLoad::Clear, &target)
            .unwrap();
        assert!(saved_state(&state, device).is_none());
    }

    #[test]
    fn sampler_load_refuses_devices_that_play_no_programs() {
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let synth = add_track(&state, &target, "builtin.synth");
        let error = state.sampler_load(synth, &sfz_load(), &target).unwrap_err();
        assert!(error.contains("does not play sample programs"), "{error}");
        assert!(state.sampler_load(999_999, &sfz_load(), &target).is_err());
        let sampler = add_track(&state, &target, "builtin.sampler");
        let missing = SamplerLoad::Sfz {
            path: "/no/such/file.sfz".into(),
        };
        assert!(state.sampler_load(sampler, &missing, &target).is_err());
    }
}
