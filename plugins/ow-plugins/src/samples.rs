//! The samples of a sampler or drum machine instance.
//!
//! Samples are **referenced by path**, not embedded: the plugin state holds a [`SampleSpec`] with
//! absolute paths, and loading it reads the files again. A file that is gone leaves its zones
//! silent. Everything here runs on a control thread except [`SampleSlot::sync`].

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ow_dsp::Device;
use ow_dsp::instruments::drum::PADS;
use ow_dsp::instruments::sampler::{LoadedProgram, Program, SampleData, sfz};
use ow_media::import::{ImportLimits, decode_file, probe_rate, resample};
use ow_media::sampler::{
    DrumPad, MAX_SFZ_BYTES, SampleRef, SamplerSource, SamplerState, build_program, drum_sfz,
    pad_sample_path, read_wav_sampler_info, sample_data, scale_loop, single_sample_sfz,
};
use serde::{Deserialize, Serialize};

/// Version of [`SampleSpec`] this build writes and reads.
pub const SPEC_VERSION: u32 = 1;
/// Largest saved sample list, in bytes of JSON.
pub const MAX_SPEC_BYTES: usize = 64 * 1024;
/// Longest sample or SFZ path, in bytes.
pub const MAX_PATH_BYTES: usize = 2048;
/// Most distinct samples one SFZ may name.
pub const MAX_SAMPLES: usize = 1024;
/// Most decoded samples (frames times channels) of one instance: 1 GiB of `f32`.
pub const MAX_DECODED: u64 = 1 << 28;

/// One loaded pad.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PadSpec {
    /// The pad, 0 to 15.
    pub pad: u8,
    /// Its sample file.
    pub path: String,
}

/// What an instance has loaded: an SFZ or one sample (sampler), or pads (drum machine).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SampleSpec {
    /// [`SPEC_VERSION`].
    pub version: u32,
    /// An SFZ file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfz: Option<String>,
    /// One sample across the keyboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<String>,
    /// The drum machine's loaded pads.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pads: Vec<PadSpec>,
}

impl Default for SampleSpec {
    fn default() -> Self {
        Self {
            version: SPEC_VERSION,
            sfz: None,
            sample: None,
            pads: Vec::new(),
        }
    }
}

/// Why a sample list was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecError {
    /// Not a sample list.
    Malformed,
    /// Written by a newer version.
    Version(u32),
    /// Over a limit, or a path or pad that is not allowed.
    Invalid(&'static str),
}

impl std::fmt::Display for SpecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed => f.write_str("the sample list is damaged"),
            Self::Version(v) => write!(f, "sample list version {v} is not supported"),
            Self::Invalid(why) => write!(f, "invalid sample list: {why}"),
        }
    }
}

impl std::error::Error for SpecError {}

/// Whether `path` names a network share: it starts with two separators. Windows reads either of
/// `/` and `\` in that prefix, in any mix.
fn is_network(path: &str) -> bool {
    matches!(path.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
}

fn check_path(path: &str) -> Result<(), SpecError> {
    if path.len() > MAX_PATH_BYTES {
        return Err(SpecError::Invalid("a path is too long"));
    }
    // A network path in a project someone else made would contact their server on open.
    if is_network(path) {
        return Err(SpecError::Invalid("network paths are not loaded"));
    }
    if !Path::new(path).is_absolute() && !is_other_system(path) {
        return Err(SpecError::Invalid("a path is not absolute"));
    }
    Ok(())
}

/// Whether `path` is absolute on the other family of systems: a project saved there holds such
/// paths. They are kept, so saving here does not lose them, and never read ([`check_file`]).
fn is_other_system(path: &str) -> bool {
    if cfg!(windows) {
        path.starts_with('/')
    } else {
        matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
    }
}

impl SampleSpec {
    /// Whether this list fits a drum machine (`drum`) or a sampler and stays within the limits.
    pub fn check(&self, drum: bool) -> Result<(), SpecError> {
        if self.version != SPEC_VERSION {
            return Err(SpecError::Version(self.version));
        }
        if drum && (self.sfz.is_some() || self.sample.is_some()) {
            return Err(SpecError::Invalid("a drum machine only has pads"));
        }
        if !drum && !self.pads.is_empty() {
            return Err(SpecError::Invalid("a sampler has no pads"));
        }
        if self.sfz.is_some() && self.sample.is_some() {
            return Err(SpecError::Invalid("both an SFZ and a sample"));
        }
        let mut used = [false; PADS];
        for pad in &self.pads {
            let slot = used
                .get_mut(usize::from(pad.pad))
                .ok_or(SpecError::Invalid("there is no such pad"))?;
            if std::mem::replace(slot, true) {
                return Err(SpecError::Invalid("a pad is listed twice"));
            }
        }
        let paths = self.pads.iter().map(|p| &p.path);
        for path in paths.chain(&self.sfz).chain(&self.sample) {
            check_path(path)?;
        }
        Ok(())
    }

    /// Reads a saved list for a drum machine (`drum`) or a sampler.
    pub fn parse(json: &str, drum: bool) -> Result<Self, SpecError> {
        if json.len() > MAX_SPEC_BYTES {
            return Err(SpecError::Invalid("the sample list is too large"));
        }
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|_| SpecError::Malformed)?;
        // Read the version first, so that a newer list is named as one.
        let version = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or(SpecError::Malformed)?;
        if version != u64::from(SPEC_VERSION) {
            return Err(SpecError::Version(
                u32::try_from(version).unwrap_or(u32::MAX),
            ));
        }
        let spec: Self = serde_json::from_value(value).map_err(|_| SpecError::Malformed)?;
        spec.check(drum)?;
        Ok(spec)
    }
}

/// Refuses a network path before anything asks the file system about it, then anything that is
/// not a regular file.
fn check_file(path: &Path) -> Result<(), String> {
    if is_network(&path.to_string_lossy()) {
        return Err("network paths are not loaded".to_owned());
    }
    // `/Users/...` on Windows would otherwise be looked for on the current drive.
    if !path.is_absolute() {
        return Err("not a path of this system".to_owned());
    }
    if !fs::metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Err("not a file".to_owned());
    }
    Ok(())
}

/// Decodes files once each at the host's rate, within [`MAX_DECODED`].
struct Loader {
    rate: u32,
    decoded: u64,
}

impl Loader {
    fn load(&mut self, path: &Path) -> Result<Arc<SampleData>, String> {
        check_file(path)?;
        let limits = ImportLimits {
            max_samples: MAX_DECODED - self.decoded,
            ..ImportLimits::default()
        };
        let pcm = decode_file(path, &limits).map_err(|e| e.to_string())?;
        // The app resamples a sample when it imports it, so the device plays the same data here.
        let pcm =
            resample(pcm, self.rate, MAX_DECODED - self.decoded).map_err(|e| e.to_string())?;
        self.decoded += (pcm.frames() * pcm.channels.len()) as u64;
        let loops = read_wav_sampler_info(path).and_then(|info| {
            info.loop_points
                .map(|points| scale_loop(points, info.sample_rate, self.rate))
        });
        sample_data(&pcm.channels, self.rate, loops).map(Arc::new)
    }
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

fn read_sfz(path: &str) -> Result<String, String> {
    check_file(Path::new(path))?;
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_SFZ_BYTES {
        return Err("not an SFZ file, or larger than 4 MiB".to_owned());
    }
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|e| e.to_string())
}

/// The program `spec` describes for a host at `rate`, and one line for each thing that could not
/// be loaded.
pub fn build(spec: &SampleSpec, rate: u32) -> (Option<Arc<Program>>, Vec<String>) {
    let mut problems = Vec::new();
    // Path as the SFZ text names it, to the file on disk.
    let mut files: HashMap<String, PathBuf> = HashMap::new();
    let mut refs = Vec::new();
    let mut add = |name: String, file: PathBuf| {
        if files.len() < MAX_SAMPLES && !files.contains_key(&name) {
            refs.push(SampleRef {
                path: name.clone(),
                media: refs.len() as u64,
                name: name.clone(),
                loop_points: None,
                // The SFZ's frame opcodes count the file's own frames.
                source_rate: check_file(&file).ok().and_then(|()| probe_rate(&file)),
            });
            files.insert(name, file);
        }
    };
    let (source, text) = if let Some(path) = &spec.sfz {
        let text = match read_sfz(path) {
            Ok(text) => text,
            Err(error) => return (None, vec![format!("{path}: {error}")]),
        };
        let folder = Path::new(path).parent().map(Path::to_path_buf);
        for region in &sfz::parse(&text).regions {
            if region.sample.starts_with('*') {
                continue;
            }
            let relative = region.sample.replace('\\', "/");
            let file = folder
                .as_deref()
                .map_or_else(|| PathBuf::from(&relative), |f| f.join(&relative));
            add(region.sample.clone(), file);
        }
        (SamplerSource::Sfz { path: path.clone() }, text)
    } else if let Some(path) = &spec.sample {
        let name = pad_sample_path(0, &file_name(path));
        let root_key = check_file(Path::new(path))
            .ok()
            .and_then(|()| read_wav_sampler_info(Path::new(path)))
            .and_then(|info| info.root_key)
            .unwrap_or(60);
        add(name.clone(), PathBuf::from(path));
        (
            SamplerSource::Sample {
                root_key,
                one_shot: false,
            },
            single_sample_sfz(&name, root_key, false),
        )
    } else if !spec.pads.is_empty() {
        let pads: Vec<DrumPad> = spec
            .pads
            .iter()
            .map(|p| {
                let name = file_name(&p.path);
                let path = format!("{}/{}", p.pad, pad_sample_path(p.pad, &name));
                add(path.clone(), PathBuf::from(&p.path));
                DrumPad {
                    pad: p.pad,
                    path,
                    name,
                    one_shot: true,
                }
            })
            .collect();
        let text = drum_sfz(&pads);
        (SamplerSource::Drum { pads }, text)
    } else {
        return (None, problems);
    };
    let state = SamplerState {
        version: ow_media::sampler::STATE_VERSION,
        name: String::new(),
        source,
        sfz: text,
        samples: refs,
        missing: Vec::new(),
        warnings: Vec::new(),
        summary: Default::default(),
    };
    let mut loader = Loader { rate, decoded: 0 };
    let mut failures = Vec::new();
    let (program, warnings, _) = build_program(
        &state,
        rate,
        |_| None,
        |sample| {
            let file = files
                .get(&sample.path)
                .ok_or_else(|| "too many samples".to_owned())?;
            loader
                .load(file)
                .inspect_err(|e| failures.push(format!("{}: {e}", file.display())))
        },
    );
    problems.append(&mut failures);
    problems.extend(warnings);
    (Some(Arc::new(program)), problems)
}

#[derive(Default)]
struct Content {
    spec: SampleSpec,
    program: Option<Arc<Program>>,
    problems: Vec<String>,
}

/// What the control thread hands the audio thread, and gets back to free.
#[derive(Default)]
struct Handoff {
    changed: bool,
    next: Option<Box<LoadedProgram>>,
    retired: Option<Box<LoadedProgram>>,
}

/// The rate samples are loaded at until a host activates the instance.
const DEFAULT_RATE: u32 = 48_000;

/// The samples of one instance.
pub struct SampleSlot {
    drum: bool,
    /// The host's sample rate. Held while loading, so loads and rate changes do not cross.
    rate: Mutex<u32>,
    content: Mutex<Content>,
    handoff: Mutex<Handoff>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SampleSlot {
    /// Nothing loaded.
    pub fn new(drum: bool) -> Self {
        Self {
            drum,
            rate: Mutex::new(DEFAULT_RATE),
            content: Mutex::default(),
            handoff: Mutex::default(),
        }
    }

    /// True for a drum machine (pads), false for a sampler.
    pub fn is_drum(&self) -> bool {
        self.drum
    }

    /// What is loaded.
    pub fn spec(&self) -> SampleSpec {
        lock(&self.content).spec.clone()
    }

    /// What could not be loaded last time.
    pub fn problems(&self) -> Vec<String> {
        lock(&self.content).problems.clone()
    }

    /// Loads `spec`. Reads and decodes its files on the calling thread.
    pub fn set(&self, spec: SampleSpec) -> Result<(), SpecError> {
        spec.check(self.drum)?;
        if serde_json::to_string(&spec).map_or(true, |json| json.len() > MAX_SPEC_BYTES) {
            return Err(SpecError::Invalid("the sample list is too large"));
        }
        let rate = lock(&self.rate);
        self.load(spec, *rate);
        Ok(())
    }

    /// Takes the host's sample rate, and reloads the samples if it differs from the one they
    /// were loaded at. Reads and decodes their files on the calling thread.
    pub fn set_rate(&self, rate: f32) {
        let mut current = lock(&self.rate);
        // `as` saturates, and resampling refuses a rate out of range.
        let rate = rate.round() as u32;
        if *current != rate {
            *current = rate;
            self.load(self.spec(), rate);
        }
    }

    /// Builds `spec`, already checked, at `rate` and hands it to the audio thread. The caller
    /// holds the `rate` lock.
    fn load(&self, spec: SampleSpec, rate: u32) {
        let (program, problems) = build(&spec, rate);
        let mut content = lock(&self.content);
        content.spec = spec;
        content.program.clone_from(&program);
        content.problems = problems;
        let mut handoff = lock(&self.handoff);
        handoff.retired = None;
        handoff.next = program.map(LoadedProgram::boxed);
        handoff.changed = true;
    }

    /// Unloads everything.
    pub fn clear(&self) {
        // An empty list passes every check.
        let _ = self.set(SampleSpec::default());
    }

    /// The saved form of what is loaded.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&lock(&self.content).spec).unwrap_or_default()
    }

    /// Loads a saved list; on an error nothing changes.
    pub fn load_json(&self, json: &str) -> Result<(), SpecError> {
        self.set(SampleSpec::parse(json, self.drum)?)
    }

    /// Gives a new device (before it processes) what is loaded.
    pub fn install(&self, device: &mut dyn Device) {
        let content = lock(&self.content);
        let mut handoff = lock(&self.handoff);
        handoff.changed = false;
        handoff.next = None;
        handoff.retired = None;
        drop(device.swap_program(content.program.clone().map(LoadedProgram::boxed)));
    }

    /// Audio thread: takes a newly loaded program. Never blocks, allocates or frees.
    pub fn sync(&self, device: &mut dyn Device) {
        let Ok(mut handoff) = self.handoff.try_lock() else {
            return;
        };
        if handoff.changed && handoff.retired.is_none() {
            handoff.changed = false;
            let next = handoff.next.take();
            handoff.retired = device.swap_program(next);
        }
    }
}
