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
//! registering the media and the edit take it. When the engine's rate is known
//! (`PlanTarget::sample_rate`), the program is also built here, on a clone of the compile
//! context, so the edit's compile under the lock finds it in the cache. A sample the SFZ names that cannot be found or
//! imported is reported in the answer and its zones are silent; the load still succeeds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ow_dsp::instruments::sampler::sfz;
use ow_ipc::{EditCommand, SamplerLoad, SamplerLoadReply, UiCommand};
use ow_media::import::{Imported, probe_rate};
use ow_media::peaks::Pyramid;
use ow_media::sampler::{
    MAX_SFZ_BYTES, STATE_FORMAT, STATE_VERSION, SampleRef, SamplerSource, SamplerState, clear_pad,
    pad_sample_path, read_wav_sampler_info, scale_loop, set_pad, single_sample_sfz, summarize,
};
use ow_model::{Device, DeviceId, MediaId, MediaItem, Project, StateChunk};
use ow_plugin_host::{decode_state, encode_state};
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
    /// Set for a drum pad load: the pad and whether it plays one-shot. The one file goes onto
    /// that pad of the device's current pads.
    pad: Option<(u8, bool)>,
    name: String,
    source: SamplerSource,
    sfz: String,
    files: Vec<PreparedFile>,
    missing: Vec<String>,
    warnings: Vec<String>,
}

/// One imported sample, ready to register.
struct PreparedFile {
    /// The path as the SFZ map lists it.
    path: String,
    imported: Imported,
    /// The loop stored in the original file, at the import's rate.
    loop_points: Option<[u64; 2]>,
    /// The original file's rate (the SFZ's frame opcodes count its frames).
    source_rate: Option<u32>,
    /// Its waveform file, built here (before the control lock is taken).
    peaks: PathBuf,
}

/// Imports `file` into `root` at `rate`, builds its waveform and reads what the sampler needs
/// from the original (its rate, the `smpl` loop). Answers the file's stored root key too.
fn import_sample(
    root: &Path,
    rate: u32,
    path: String,
    file: &Path,
) -> Result<(PreparedFile, Option<u8>), String> {
    let imported = import_into(root, file, rate)?;
    let peaks = peak_path(root, &imported.hash);
    if !peaks.exists() {
        Pyramid::from_wav(&root.join(&imported.path))
            .and_then(|pyramid| pyramid.write(&peaks))
            .map_err(|error| format!("could not build the waveform: {error}"))?;
    }
    let (root_key, loop_points) = file_info(file, rate);
    let prepared = PreparedFile {
        path,
        imported,
        loop_points,
        source_rate: probe_rate(file),
        peaks,
    };
    Ok((prepared, root_key))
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
        match import_sample(root, rate, sample.to_owned(), &file) {
            Ok((prepared, _)) => files.push(prepared),
            Err(error) => {
                warnings.push(error);
                missing.push(sample.to_owned());
            }
        }
    }
    Ok(Prepared {
        pad: None,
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
    // The SFZ value runs to the next opcode: keep the key free of what could end it early.
    let name = file_name(path);
    let safe = !name.contains(['=', '<', '>', '\n', '\r', '\\', '/']) && !name.starts_with('*');
    let sample = if safe { name } else { "sample.wav".into() };
    let (prepared, stored_key) = import_sample(root, rate, sample.clone(), path)?;
    let key = root_key.or(stored_key).unwrap_or(60);
    Ok(Prepared {
        pad: None,
        name: stem(path),
        source: SamplerSource::Sample {
            root_key: key,
            one_shot,
        },
        sfz: single_sample_sfz(&sample, key, one_shot),
        files: vec![prepared],
        missing: vec![],
        warnings: vec![],
    })
}

/// Imports one sample for drum machine pad `pad`.
fn prepare_pad(
    root: &Path,
    rate: u32,
    pad: u8,
    path: &Path,
    one_shot: bool,
) -> Result<Prepared, String> {
    if usize::from(pad) >= ow_dsp::instruments::drum::PADS {
        return Err(format!(
            "pad must be 0 to {}",
            ow_dsp::instruments::drum::PADS - 1
        ));
    }
    let sample = pad_sample_path(pad, &file_name(path));
    let (prepared, _) = import_sample(root, rate, sample, path)?;
    Ok(Prepared {
        pad: Some((pad, one_shot)),
        name: stem(path),
        source: SamplerSource::Drum { pads: Vec::new() },
        sfz: String::new(),
        files: vec![prepared],
        missing: vec![],
        warnings: vec![],
    })
}

/// The program state stored in `chunks`, if any.
fn current_program(chunks: &[StateChunk]) -> Option<SamplerState> {
    chunks
        .iter()
        .find(|chunk| chunk.format == STATE_FORMAT)
        .and_then(|chunk| decode_state(&chunk.data))
        .and_then(|bytes| SamplerState::from_bytes(&bytes))
}

/// Refuses a pad edit on a device whose program is not a drum kit (an SFZ or a single sample):
/// writing or clearing a pad would replace the whole program.
fn check_pads_keep_the_program(device: u64, loaded: Option<&Device>) -> Result<(), String> {
    match loaded.and_then(|loaded| current_program(&loaded.state)) {
        Some(program) if !matches!(program.source, SamplerSource::Drum { .. }) => Err(format!(
            "device {device} has a program that is not a drum kit; clear it before editing pads"
        )),
        _ => Ok(()),
    }
}

/// What a load answers for the program `saved` (or `None`: nothing loaded).
fn reply_for(
    saved: Option<&SamplerState>,
    missing: Vec<String>,
    warnings: Vec<String>,
) -> SamplerLoadReply {
    match saved {
        Some(saved) => SamplerLoadReply {
            name: saved.name.clone(),
            zones: saved.summary.zones as u32,
            samples: saved.samples.len() as u32,
            keys: saved.summary.keys,
            missing,
            warnings,
        },
        None => SamplerLoadReply {
            name: String::new(),
            zones: 0,
            samples: 0,
            keys: None,
            missing: vec![],
            warnings: vec![],
        },
    }
}

/// Why `edit` must be refused: it removes media that a sampler's program still uses once the
/// edit's own device changes are applied (the program would lose that sample for good, since
/// the pool entry is what finds its file). `None` when nothing it removes is in use.
///
/// The model treats device state as opaque, so this check lives here, on the path every UI and
/// MCP edit takes (`Control::run`).
pub(super) fn media_still_used(project: &Project, edit: &EditCommand) -> Option<String> {
    let mut removed = Vec::new();
    // A device's state after the edit: `None` when the edit removes the device.
    let mut after: BTreeMap<DeviceId, Option<Vec<StateChunk>>> = BTreeMap::new();
    walk(project, edit, &mut removed, &mut after);
    for media in removed {
        for (id, device) in &project.devices {
            let state = match after.get(id) {
                Some(None) => continue,
                Some(Some(state)) => state,
                None => &device.state,
            };
            if uses(state, media) {
                return Some(format!(
                    "media {} is still in use by sampler device {}: load another program into it first",
                    media.0, id.0
                ));
            }
        }
    }
    None
}

fn walk(
    project: &Project,
    edit: &EditCommand,
    removed: &mut Vec<MediaId>,
    after: &mut BTreeMap<DeviceId, Option<Vec<StateChunk>>>,
) {
    match edit {
        EditCommand::RemoveMedia { id } => removed.push(*id),
        EditCommand::SetDeviceState { device, state } => {
            after.insert(*device, Some(state.clone()));
        }
        EditCommand::RemoveDevice { id } => {
            after.insert(*id, None);
        }
        EditCommand::RemoveTrack { id } => {
            if let Some(track) = project.track(*id) {
                for device in track.instrument.iter().chain(&track.strip.inserts) {
                    after.insert(*device, None);
                }
            }
        }
        EditCommand::Batch { commands } => {
            for command in commands {
                walk(project, command, removed, after);
            }
        }
        _ => {}
    }
}

/// True when `state` holds a sampler program that plays `media`.
fn uses(state: &[StateChunk], media: MediaId) -> bool {
    state
        .iter()
        .filter(|chunk| chunk.format == STATE_FORMAT)
        .filter_map(|chunk| decode_state(&chunk.data))
        .filter_map(|bytes| SamplerState::from_bytes(&bytes))
        .any(|program| program.media().any(|id| id == media.0))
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
        self.sampler_load_with(device, load, target, || {})
    }

    /// [`sampler_load`](Self::sampler_load) with a hook that runs while the program is built
    /// outside the lock (where a project change can slip in; tests use it to cause one).
    pub(super) fn sampler_load_with(
        &self,
        device: u64,
        load: &SamplerLoad,
        target: &dyn PlanTarget,
        during_build: impl FnOnce(),
    ) -> Result<SamplerLoadReply, String> {
        let id = DeviceId(device);
        let changed = || "the project changed while the samples were loaded; load again".to_owned();
        let (root, rate, epoch) = {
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
            let pad_load = matches!(load, SamplerLoad::Pad { .. } | SamplerLoad::ClearPad { .. });
            if pad_load && kind != ow_dsp::instruments::drum::KIND {
                return Err(format!(
                    "device {device} ({kind}) has no pads; pads belong to a {}",
                    ow_dsp::instruments::drum::KIND
                ));
            }
            if pad_load {
                check_pads_keep_the_program(device, control.session().project().devices.get(&id))?;
            }
            if let SamplerLoad::ClearPad { pad } = load
                && usize::from(*pad) >= ow_dsp::instruments::drum::PADS
            {
                return Err(format!(
                    "pad must be 0 to {}",
                    ow_dsp::instruments::drum::PADS - 1
                ));
            }
            (
                control.media_root_for_import()?,
                control.session().project().settings.sample_rate,
                control.epoch(),
            )
        };
        let prepared = match load {
            SamplerLoad::Clear | SamplerLoad::ClearPad { .. } => None,
            SamplerLoad::Pad {
                pad,
                path,
                one_shot,
            } => Some(prepare_pad(&root, rate, *pad, Path::new(path), *one_shot)?),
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
        if control.epoch() != epoch
            || control.media_root_for_import()? != root
            || control.session().project().settings.sample_rate != rate
        {
            return Err(changed());
        }
        let existing = control
            .session()
            .project()
            .devices
            .get(&id)
            .ok_or_else(|| format!("device {device} does not exist"))?
            .state
            .clone();
        // Again: the program may have changed while the samples were read.
        if matches!(load, SamplerLoad::Pad { .. } | SamplerLoad::ClearPad { .. }) {
            check_pads_keep_the_program(device, control.session().project().devices.get(&id))?;
        }
        let program = current_program(&existing);
        let mut state: Vec<StateChunk> = existing
            .into_iter()
            .filter(|chunk| chunk.format != STATE_FORMAT)
            .collect();
        let mut commands = Vec::new();
        // Media from the pool the program reuses, with the path it had: it must still be there
        // when the edit is applied.
        let mut reused: Vec<(MediaId, String)> = Vec::new();
        let reply = match prepared {
            None => {
                // `clear` empties the device; `clear_pad` keeps the other pads.
                let kept = match load {
                    SamplerLoad::ClearPad { pad } => clear_pad(program.as_ref(), *pad),
                    _ => None,
                };
                if let Some(kept) = &kept {
                    let pool = &control.session().project().media_pool;
                    for media in kept.media() {
                        if let Some(item) = pool.get(&MediaId(media))
                            && !reused.iter().any(|(r, _)| r.0 == media)
                        {
                            reused.push((item.id, item.path.clone()));
                        }
                    }
                    state.push(StateChunk {
                        format: STATE_FORMAT.into(),
                        data: encode_state(&kept.to_bytes()),
                    });
                }
                reply_for(kept.as_ref(), vec![], vec![])
            }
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
                let mut fresh: Vec<&PreparedFile> = Vec::new();
                for file in &prepared.files {
                    if !pool.contains_key(&file.imported.path)
                        && !fresh.iter().any(|f| f.imported.path == file.imported.path)
                    {
                        fresh.push(file);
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
                for file in &prepared.files {
                    if let Some(id) = pool.get(&file.imported.path)
                        && !reused.iter().any(|(r, _)| r == id)
                    {
                        reused.push((*id, file.imported.path.clone()));
                    }
                }
                let mut media: BTreeMap<String, MediaId> = pool;
                for (file, raw) in fresh.iter().zip(&ids) {
                    let item = MediaId(*raw);
                    let imported = &file.imported;
                    self.peaks.register(item.0, file.peaks.clone());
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
                    .filter_map(|file| {
                        Some(SampleRef {
                            path: file.path.clone(),
                            media: media.get(&file.imported.path)?.0,
                            name: display_name(&file.imported.name),
                            loop_points: file.loop_points,
                            source_rate: file.source_rate,
                        })
                    })
                    .collect();
                let saved = if let Some((pad, one_shot)) = prepared.pad {
                    let sample = samples
                        .into_iter()
                        .next()
                        .ok_or("the pad's sample was not imported")?;
                    // The other pads keep their samples; their media must still be in the pool
                    // when the edit applies.
                    let saved = set_pad(program.as_ref(), pad, sample, one_shot);
                    let pool = &control.session().project().media_pool;
                    for media in saved.media() {
                        if let Some(item) = pool.get(&MediaId(media))
                            && !reused.iter().any(|(r, _)| r.0 == media)
                        {
                            reused.push((item.id, item.path.clone()));
                        }
                    }
                    saved
                } else {
                    let summary = summarize(&prepared.sfz, |path| {
                        samples.iter().any(|sample| sample.path == path)
                    });
                    SamplerState {
                        version: STATE_VERSION,
                        name: prepared.name.clone(),
                        source: prepared.source,
                        sfz: prepared.sfz,
                        samples,
                        missing: prepared.missing.clone(),
                        warnings: prepared.warnings.clone(),
                        summary,
                    }
                };
                state.push(StateChunk {
                    format: STATE_FORMAT.into(),
                    data: encode_state(&saved.to_bytes()),
                });
                reply_for(Some(&saved), prepared.missing, prepared.warnings)
            }
        };
        // Build the program now, outside the lock, as the edit's compile will (same chunk, media
        // and rate), so that compile finds it in the cache instead of decoding every sample
        // under the lock. Without a known engine rate the compile builds it.
        let loading = state.iter().any(|chunk| chunk.format == STATE_FORMAT);
        if loading && let Some(engine_rate) = target.sample_rate() {
            let mut project = control.session().project().clone();
            let ctx = control.ctx.clone();
            drop(control);
            for command in &commands {
                if let EditCommand::AddMedia { item } = command {
                    project.media_pool.insert(item.id, item.clone());
                }
            }
            if let Some(after) = project.devices.get_mut(&id) {
                after.state = state.clone();
                let after = after.clone();
                ctx.programs
                    .prepare(&after, &project, &root, &ctx.sources, engine_rate);
            }
            during_build();
            control = lock(&self.control);
            let project = control.session().project();
            let taken = commands.iter().any(|command| {
                matches!(command, EditCommand::AddMedia { item }
                    if project.media_pool.contains_key(&item.id)
                        || project.media_pool.values().any(|m| m.path == item.path))
            });
            let gone = reused
                .iter()
                .any(|(media, path)| project.media_pool.get(media).map(|m| &m.path) != Some(path));
            if taken
                || gone
                || control.epoch() != epoch
                || !project.devices.contains_key(&id)
                || project.settings.sample_rate != rate
                || control.media_root() != root
            {
                return Err(changed());
            }
        }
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
            ("tones", 3, 3)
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
    fn sampler_load_pad_all_sixteen_survive_save_and_reopen_and_bad_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let drum = add_track(&state, &target, "builtin.drum");
        let file = fixture().with_file_name("samples").join("tone_low.wav");
        let pad = |pad: u8, path: &std::path::Path| SamplerLoad::Pad {
            pad,
            path: path.to_string_lossy().into_owned(),
            one_shot: true,
        };
        let loaded = |state: &IpcState| -> Vec<u8> {
            let Some(saved) = saved_state(state, drum) else {
                return Vec::new();
            };
            let SamplerSource::Drum { pads } = saved.source else {
                panic!("a drum state");
            };
            pads.iter().map(|p| p.pad).collect()
        };
        for p in 0..16 {
            state.sampler_load(drum, &pad(p, &file), &target).unwrap();
            assert_eq!(loaded(&state), (0..=p).collect::<Vec<_>>());
        }

        // A file that is missing or is not audio is an error and changes nothing.
        let text = dir.path().join("not_audio.wav");
        std::fs::write(&text, b"not audio").unwrap();
        let before = saved_state(&state, drum).unwrap();
        for bad in [dir.path().join("absent.wav"), text] {
            assert!(state.sampler_load(drum, &pad(3, &bad), &target).is_err());
        }
        assert!(
            state
                .sampler_load(drum, &SamplerLoad::ClearPad { pad: 16 }, &target)
                .is_err()
        );
        assert_eq!(saved_state(&state, drum).unwrap(), before);

        let bundle = dir.path().join("kit.owave");
        state.project_save(Some(&bundle), &target).unwrap();
        let reopened = IpcState::new();
        let target = CompilingTarget::default();
        reopened.project_open(&bundle, &target).unwrap();
        assert_eq!(saved_state(&reopened, drum).unwrap(), before);

        // Each pad clears without disturbing the others.
        for p in 0..16 {
            reopened
                .sampler_load(drum, &SamplerLoad::ClearPad { pad: p }, &target)
                .unwrap();
            assert_eq!(loaded(&reopened), (p + 1..16).collect::<Vec<_>>());
        }
    }

    #[test]
    fn sampler_load_pad_fills_drum_pads_one_at_a_time() {
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let drum = add_track(&state, &target, "builtin.drum");
        let samples = fixture().with_file_name("samples");
        let pad = |pad: u8, file: &str| SamplerLoad::Pad {
            pad,
            path: samples.join(file).to_string_lossy().into_owned(),
            one_shot: true,
        };
        let reply = state
            .sampler_load(drum, &pad(0, "tone_low.wav"), &target)
            .unwrap();
        assert_eq!(
            (reply.zones, reply.samples, reply.keys),
            (1, 1, Some([36, 36]))
        );
        let reply = state
            .sampler_load(drum, &pad(2, "tone_high.wav"), &target)
            .unwrap();
        assert_eq!(
            (reply.zones, reply.samples, reply.keys),
            (2, 2, Some([36, 38]))
        );
        let saved = saved_state(&state, drum).unwrap();
        let SamplerSource::Drum { pads } = &saved.source else {
            panic!("a drum state: {:?}", saved.source);
        };
        assert_eq!(pads.iter().map(|p| p.pad).collect::<Vec<_>>(), [0, 2]);
        // The compiled program has one zone per pad, on the pad's key.
        let project = lock(&state.control).session().project().clone();
        let media_root = lock(&state.control).media_root().to_path_buf();
        let ctx = CompileContext::new(&media_root);
        ow_engine::compile_project(&project, &ctx, 48_000, 512).unwrap();
        let program = ctx.programs.built(DeviceId(drum)).unwrap();
        let keys: Vec<u8> = program.zones().iter().map(|z| z.lokey).collect();
        assert_eq!(keys, [36, 38]);
        // Clearing one pad keeps the other; pads need a drum machine; pads are 0 to 15.
        let reply = state
            .sampler_load(drum, &SamplerLoad::ClearPad { pad: 0 }, &target)
            .unwrap();
        assert_eq!((reply.zones, reply.keys), (1, Some([38, 38])));
        assert!(
            state
                .sampler_load(drum, &pad(16, "tone_low.wav"), &target)
                .is_err()
        );
        let sampler = add_track(&state, &target, "builtin.sampler");
        assert!(
            state
                .sampler_load(sampler, &pad(0, "tone_low.wav"), &target)
                .is_err()
        );
        // Undo removes the sampler track, then restores the cleared pad.
        lock(&state.control)
            .command(UiCommand::Undo, &target)
            .unwrap();
        lock(&state.control)
            .command(UiCommand::Undo, &target)
            .unwrap();
        assert_eq!(saved_state(&state, drum).unwrap().samples.len(), 2);
        state
            .sampler_load(drum, &SamplerLoad::ClearPad { pad: 0 }, &target)
            .unwrap();
        state
            .sampler_load(drum, &SamplerLoad::ClearPad { pad: 2 }, &target)
            .unwrap();
        assert!(saved_state(&state, drum).is_none());

        // A single sample on the drum machine is a whole program: pad edits refuse to
        // replace it, and clearing it makes the pads usable again.
        let sample = SamplerLoad::Sample {
            path: samples.join("tone_low.wav").to_string_lossy().into_owned(),
            root_key: Some(60),
            one_shot: false,
        };
        state.sampler_load(drum, &sample, &target).unwrap();
        let loaded = saved_state(&state, drum).unwrap();
        for load in [SamplerLoad::ClearPad { pad: 3 }, pad(0, "tone_low.wav")] {
            let error = state.sampler_load(drum, &load, &target).unwrap_err();
            assert!(error.contains("not a drum kit"), "{error}");
        }
        assert_eq!(saved_state(&state, drum).unwrap(), loaded);
        state
            .sampler_load(drum, &SamplerLoad::Clear, &target)
            .unwrap();
        state
            .sampler_load(drum, &pad(0, "tone_low.wav"), &target)
            .unwrap();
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
    fn sampler_frame_opcodes_of_a_44_1_khz_sfz_play_at_the_48_khz_rate() {
        let dir = tempfile::tempdir().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(dir.path().join("t.wav"), spec).unwrap();
        for i in 0..44_100_u32 {
            let v = (f64::from(i) * 0.05).sin() * 8_000.0;
            writer.write_sample(v as i16).unwrap();
        }
        writer.finalize().unwrap();
        let sfz = dir.path().join("t.sfz");
        std::fs::write(
            &sfz,
            "<region> sample=t.wav loop_mode=loop_continuous loop_start=441 loop_end=44099",
        )
        .unwrap();
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let device = add_track(&state, &target, "builtin.sampler");
        let load = SamplerLoad::Sfz {
            path: sfz.to_string_lossy().into_owned(),
        };
        state.sampler_load(device, &load, &target).unwrap();
        let saved = saved_state(&state, device).unwrap();
        assert_eq!(saved.samples[0].source_rate, Some(44_100));
        let control = lock(&state.control);
        let project = control.session().project().clone();
        let ctx = CompileContext::new(control.media_root());
        drop(control);
        ow_engine::compile_project(&project, &ctx, 48_000, 512).unwrap();
        let program = ctx.programs.built(DeviceId(device)).unwrap();
        let zone = program.zones()[0];
        assert_eq!((zone.loop_start, zone.loop_end), (Some(480), Some(47_999)));
    }

    #[test]
    fn sampler_media_cannot_be_removed_while_a_program_uses_it() {
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let device = add_track(&state, &target, "builtin.sampler");
        state.sampler_load(device, &sfz_load(), &target).unwrap();
        let media = MediaId(saved_state(&state, device).unwrap().samples[0].media);
        let mut control = lock(&state.control);
        let remove = EditCommand::RemoveMedia { id: media };
        let error = control
            .command(
                UiCommand::Edit {
                    edit: remove.clone(),
                },
                &target,
            )
            .unwrap_err();
        assert!(error.contains("still in use by sampler device"), "{error}");
        assert!(control.session().project().media_pool.contains_key(&media));
        // Clearing the program in the same batch frees it.
        let batch = EditCommand::Batch {
            commands: vec![
                EditCommand::SetDeviceState {
                    device: DeviceId(device),
                    state: vec![],
                },
                remove,
            ],
        };
        control
            .command(UiCommand::Edit { edit: batch }, &target)
            .unwrap();
        assert!(!control.session().project().media_pool.contains_key(&media));
    }

    #[test]
    fn sampler_media_in_use_follows_the_edit_s_own_removals() {
        let state = IpcState::new();
        let target = CompilingTarget::default();
        let sampler = add_track(&state, &target, "builtin.sampler");
        let other = add_track(&state, &target, "builtin.synth");
        state.sampler_load(sampler, &sfz_load(), &target).unwrap();
        let control = lock(&state.control);
        let project = control.session().project();
        let media = MediaId(saved_state_of(project, sampler).samples[0].media);
        let track_of = |device: u64| {
            project
                .tracks
                .iter()
                .find(|t| t.instrument == Some(DeviceId(device)))
                .unwrap()
                .id
        };
        let remove = EditCommand::RemoveMedia { id: media };
        // Removing the sampler's track with the media: nothing uses it any more.
        let with_track = EditCommand::Batch {
            commands: vec![
                EditCommand::RemoveTrack {
                    id: track_of(sampler),
                },
                remove.clone(),
            ],
        };
        assert_eq!(super::media_still_used(project, &with_track), None);
        // Removing some other device does not free it.
        let other_device = EditCommand::Batch {
            commands: vec![
                EditCommand::RemoveDevice {
                    id: DeviceId(other),
                },
                remove.clone(),
            ],
        };
        let reason = super::media_still_used(project, &other_device).unwrap();
        assert!(
            reason.contains(&format!("sampler device {sampler}")),
            "{reason}"
        );
        // Removing the sampler device itself does.
        let own_device = EditCommand::Batch {
            commands: vec![
                EditCommand::RemoveDevice {
                    id: DeviceId(sampler),
                },
                remove,
            ],
        };
        assert_eq!(super::media_still_used(project, &own_device), None);
    }

    fn saved_state_of(project: &ow_model::Project, device: u64) -> SamplerState {
        let chunk = project.devices[&DeviceId(device)]
            .state
            .iter()
            .find(|c| c.format == STATE_FORMAT)
            .unwrap();
        SamplerState::from_bytes(&decode_state(&chunk.data).unwrap()).unwrap()
    }

    #[test]
    fn sampler_load_builds_the_program_before_the_edit_so_its_compile_is_a_cache_hit() {
        let state = IpcState::new();
        let target = CompilingTarget {
            rate: Some(48_000),
            ..CompilingTarget::default()
        };
        let device = add_track(&state, &target, "builtin.sampler");
        let mut prepared = None;
        state
            .sampler_load_with(device, &sfz_load(), &target, || {
                prepared = Some(lock(&state.control).ctx.programs.builds());
            })
            .unwrap();
        let prepared = prepared.expect("the program was built outside the lock");
        assert!(prepared >= 1);
        let after = lock(&state.control).ctx.programs.builds();
        assert_eq!(after, prepared, "the edit's compile found the program");
    }

    #[test]
    fn sampler_load_refuses_when_the_pool_changes_while_it_builds() {
        let state = IpcState::new();
        let target = CompilingTarget {
            rate: Some(48_000),
            ..CompilingTarget::default()
        };
        let device = add_track(&state, &target, "builtin.sampler");
        state.sampler_load(device, &sfz_load(), &target).unwrap();
        let reused = MediaId(saved_state(&state, device).unwrap().samples[0].media);
        // Loading again reuses the pool's media; meanwhile someone frees and removes one.
        let error = state
            .sampler_load_with(device, &sfz_load(), &target, || {
                let edit = EditCommand::Batch {
                    commands: vec![
                        EditCommand::SetDeviceState {
                            device: DeviceId(device),
                            state: vec![],
                        },
                        EditCommand::RemoveMedia { id: reused },
                    ],
                };
                lock(&state.control)
                    .command(UiCommand::Edit { edit }, &target)
                    .unwrap();
            })
            .unwrap_err();
        assert!(error.contains("project changed"), "{error}");
        // A new project in the window is refused too.
        let error = state
            .sampler_load_with(device, &sfz_load(), &target, || {
                state.project_new(&target).unwrap();
            })
            .unwrap_err();
        assert!(error.contains("project changed"), "{error}");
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
