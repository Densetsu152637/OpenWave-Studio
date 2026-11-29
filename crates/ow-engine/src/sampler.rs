//! Sampler programs in compiled plans.
//!
//! A device whose [`DeviceInfo::programs`](ow_dsp::DeviceInfo::programs) is set (the
//! `builtin.sampler`) plays the program its `builtin.sampler` state chunk describes
//! ([`ow_media::sampler::SamplerState`]). The compiler builds that program on the control
//! thread and installs it into the freshly created device before the plan is sent, so the
//! program reaches the audio thread inside the plan, over the plan ring, and the old plan (with
//! the old device and its program) comes back over the retire ring and is freed on the control
//! thread ([`RenderPlan`](crate::RenderPlan)). The audio thread never builds, installs or frees
//! a program.
//!
//! [`ProgramCache`] keeps each device's built program between compiles, keyed by the device id
//! and checked against the chunk, the engine rate, the media root and the media files the
//! program uses, so a recompile after an edit reuses the decoded samples instead of reading
//! them again. A device plays a new copy of its program state (round robin starts over) from
//! the new plan, like every other device node, which also starts from its constructor state.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use ow_dsp::instruments::sampler::{LoadedProgram, Program};
use ow_media::sampler::{STATE_FORMAT, SamplerState, build_program, sample_data, scale_loop};
use ow_model::{Device, DeviceId, MediaId, Project};
use ow_plugin_host::decode_state;

use crate::clips::SourceCache;

/// One device's built program and what it was built from.
#[derive(Debug)]
struct Entry {
    chunk: String,
    rate: u32,
    root: PathBuf,
    /// The media items of [`SamplerState::samples`], in order.
    media: Vec<u64>,
    /// Their files when the program was built (`None` for a media id the pool did not have).
    files: Vec<Option<PathBuf>>,
    program: Arc<Program>,
    warnings: Vec<String>,
    failed: Vec<MediaId>,
    /// What each failed sample's file looked like when it failed (`None`: no file).
    failed_files: Vec<Option<Fingerprint>>,
}

/// A file's length and modification time: enough to notice it was replaced.
type Fingerprint = (u64, Option<std::time::SystemTime>);

fn fingerprint(project: &Project, root: &Path, id: MediaId) -> Option<Fingerprint> {
    let item = project.media_pool.get(&id)?;
    let meta = std::fs::metadata(root.join(&item.path)).ok()?;
    meta.is_file().then(|| (meta.len(), meta.modified().ok()))
}

impl Entry {
    /// True when the file of a sample that failed to load appeared or changed since (restored,
    /// copied back, replaced), so the program is worth building again. A file that stays
    /// undecodable is not built again on every compile.
    fn restored(&self, project: &Project, root: &Path) -> bool {
        self.failed
            .iter()
            .zip(&self.failed_files)
            .any(|(id, before)| fingerprint(project, root, *id) != *before)
    }
}

/// What [`ProgramCache::report`] tells about a device's program.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgramReport {
    /// Zones that play.
    pub zones: usize,
    /// What building skipped (unloadable samples, SFZ warnings), one line each.
    pub warnings: Vec<String>,
    /// Media items the program names whose files could not be loaded.
    pub failed: Vec<MediaId>,
}

/// Built sampler programs by device, shared between compiles. Cloning shares the same cache.
#[derive(Debug, Clone, Default)]
pub struct ProgramCache {
    entries: Arc<Mutex<HashMap<DeviceId, Entry>>>,
    /// Programs built so far (cache misses), for tests and diagnostics.
    builds: Arc<std::sync::atomic::AtomicU64>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl ProgramCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The program of `device` (its `builtin.sampler` chunk), built or found in the cache, and
    /// the media it names that could not be loaded. `None` when the device has no (readable)
    /// program chunk: it plays silence.
    pub(crate) fn program(
        &self,
        device: &Device,
        project: &Project,
        root: &Path,
        sources: &SourceCache,
        rate: u32,
    ) -> Option<(Arc<Program>, Vec<MediaId>)> {
        let Some(chunk) = device.state.iter().find(|c| c.format == STATE_FORMAT) else {
            lock(&self.entries).remove(&device.id);
            return None;
        };
        let files_of = |media: &[u64]| -> Vec<Option<PathBuf>> {
            media
                .iter()
                .map(|id| {
                    project
                        .media_pool
                        .get(&MediaId(*id))
                        .map(|item| root.join(&item.path))
                })
                .collect()
        };
        // The cheap checks first, on the raw chunk text: an unchanged chunk needs no decoding.
        if let Some(entry) = lock(&self.entries).get(&device.id)
            && entry.chunk == chunk.data
            && entry.rate == rate
            && entry.root == root
            && entry.files == files_of(&entry.media)
            && !entry.restored(project, root)
        {
            return Some((Arc::clone(&entry.program), entry.failed.clone()));
        }
        let state = decode_state(&chunk.data).and_then(|bytes| SamplerState::from_bytes(&bytes));
        let Some(state) = state else {
            lock(&self.entries).remove(&device.id);
            return None;
        };
        let media: Vec<u64> = state.media().collect();
        let files = files_of(&media);
        let media_rate = |sample: &ow_media::sampler::SampleRef| {
            project
                .media_pool
                .get(&MediaId(sample.media))
                .map(|item| item.sample_rate)
        };
        let (program, warnings, failed) = build_program(&state, rate, media_rate, |sample| {
            let index = state
                .samples
                .iter()
                .position(|s| s.path == sample.path)
                .unwrap_or(0);
            let item = project
                .media_pool
                .get(&MediaId(sample.media))
                .ok_or_else(|| format!("media {} is not in the project", sample.media))?;
            let path = files[index]
                .as_deref()
                .ok_or_else(|| format!("media {} is not in the project", sample.media))?;
            let loaded = sources
                .load(path, rate)
                .map_err(|error| format!("{}: {error}", item.name))?;
            let loop_points = sample
                .loop_points
                .map(|points| scale_loop(points, item.sample_rate, rate));
            sample_data(&loaded.pcm.channels, rate, loop_points).map(Arc::new)
        });
        let failed: Vec<MediaId> = failed
            .into_iter()
            .map(MediaId)
            .filter(|id| project.media_pool.contains_key(id))
            .collect();
        let failed_files = failed
            .iter()
            .map(|id| fingerprint(project, root, *id))
            .collect();
        let program = Arc::new(program);
        self.builds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lock(&self.entries).insert(
            device.id,
            Entry {
                chunk: chunk.data.clone(),
                rate,
                root: root.to_path_buf(),
                media,
                files,
                program: Arc::clone(&program),
                warnings,
                failed: failed.clone(),
                failed_files,
            },
        );
        Some((program, failed))
    }

    /// Builds (or finds) `device`'s program ahead of a compile, for playback at `rate` with
    /// samples under `root` loaded through `sources`, as the compile of `project` would. Call it
    /// on a clone of the [`CompileContext`](crate::CompileContext) before taking a lock the
    /// compile runs under: the compile then finds the program in the cache (a different rate,
    /// root or chunk just builds again). Answers the media that could not be loaded.
    pub fn prepare(
        &self,
        device: &Device,
        project: &Project,
        root: &Path,
        sources: &SourceCache,
        rate: u32,
    ) -> Vec<MediaId> {
        self.program(device, project, root, sources, rate)
            .map(|(_, failed)| failed)
            .unwrap_or_default()
    }

    /// Programs built so far by this cache (and its clones): every cache miss counts one.
    pub fn builds(&self) -> u64 {
        self.builds.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What the latest build of `device`'s program reported; `None` before any compile built it.
    pub fn report(&self, device: DeviceId) -> Option<ProgramReport> {
        lock(&self.entries).get(&device).map(|entry| ProgramReport {
            zones: entry.program.zones().len(),
            warnings: entry.warnings.clone(),
            failed: entry.failed.clone(),
        })
    }

    /// The latest program built for `device` (shared; reading it allocates nothing).
    pub fn built(&self, device: DeviceId) -> Option<Arc<Program>> {
        lock(&self.entries)
            .get(&device)
            .map(|entry| Arc::clone(&entry.program))
    }

    /// Forgets the programs of devices `keep` rejects (devices that left the project).
    pub fn retain(&self, keep: impl Fn(DeviceId) -> bool) {
        lock(&self.entries).retain(|id, _| keep(*id));
    }
}

/// Installs `program` into `device`, which no other thread holds yet (it was just created).
/// The device's previous program, if any, is dropped here, on the control thread.
pub(crate) fn install(device: &mut dyn ow_dsp::Device, program: Arc<Program>) {
    let previous = device.swap_program(Some(LoadedProgram::boxed(program)));
    drop(previous);
}
