//! Mixing the project down to audio files (`export_wav`, `export_mix`): the mix, the stems, a
//! selection or the loop range, as WAV or FLAC.

use std::path::{Path, PathBuf};

use ow_engine::export::{
    TAIL_SECONDS, beat_to_frame, export_frames, render_project, render_range, render_strip,
    stem_strips, without_master_processing,
};
use ow_ipc::{
    ExportFormat, ExportOptions, ExportResult, ExportScope, MixerRef, NormalizeOptions, Project,
};
use ow_media::analysis::{Normalization, analyze, normalize};
use ow_media::export::{SampleFormat, write_flac, write_wav};

use super::IpcState;

/// `path` with the extension of `format`: added when there is none, and in place of the other
/// audio format's.
pub(crate) fn export_path(path: &Path, format: ExportFormat) -> PathBuf {
    let wanted = match format {
        ExportFormat::Flac16 | ExportFormat::Flac24 => "flac",
        ExportFormat::Wav16 | ExportFormat::Wav24 | ExportFormat::Wav32f => "wav",
    };
    let mut path = path.to_path_buf();
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
    {
        Some(extension) if extension == wanted => {}
        Some(extension) if extension == "wav" || extension == "flac" => {
            path.set_extension(wanted);
        }
        Some(_) => {
            let mut name = path.into_os_string();
            name.push(".");
            name.push(wanted);
            path = PathBuf::from(name);
        }
        None => {
            path.set_extension(wanted);
        }
    }
    path
}

fn write_audio(path: &Path, rate: u32, mix: &[f32], format: ExportFormat) -> Result<(), String> {
    match format {
        ExportFormat::Wav16 => write_wav(path, rate, 2, mix, SampleFormat::Int16),
        ExportFormat::Wav24 => write_wav(path, rate, 2, mix, SampleFormat::Int24),
        ExportFormat::Wav32f => write_wav(path, rate, 2, mix, SampleFormat::Float32),
        ExportFormat::Flac16 => write_flac(path, rate, 2, mix, SampleFormat::Int16),
        ExportFormat::Flac24 => write_flac(path, rate, 2, mix, SampleFormat::Int24),
    }
    .map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// The file of stem number `index` (from 1) of the strip named `name`, beside `base`.
fn stem_path(base: &Path, index: usize, name: &str) -> PathBuf {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*."#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(60)
        .collect();
    let stem = base.file_stem().unwrap_or_default().to_string_lossy();
    let extension = base.extension().unwrap_or_default().to_string_lossy();
    base.with_file_name(format!("{stem} - {index:02} {name}.{extension}"))
}

fn strip_name(project: &Project, strip: MixerRef) -> String {
    match strip {
        MixerRef::Track(id) => project.tracks.iter().find(|t| t.id == id).map(|t| &t.name),
        MixerRef::Bus(id) => project.buses.iter().find(|b| b.id == id).map(|b| &b.name),
        MixerRef::Master => None,
    }
    .cloned()
    .unwrap_or_default()
}

/// The frames a selection or loop export covers; `None` for the whole project.
fn chosen_range(
    project: &Project,
    options: &ExportOptions,
) -> Result<Option<(usize, usize)>, String> {
    let range = match options.scope {
        ExportScope::Mix | ExportScope::Stems => return Ok(None),
        ExportScope::Selection => options.range.ok_or("select a range to export")?,
        ExportScope::Loop => project
            .settings
            .loop_range
            .ok_or("the project has no loop range")?,
    };
    if !(range.start.is_finite() && range.end.is_finite() && range.start >= 0.0) {
        return Err("the range must be two beats from the start of the project".into());
    }
    let frame = |beat| usize::try_from(beat_to_frame(project, beat)).unwrap_or(usize::MAX);
    let (start, end) = (frame(range.start), frame(range.end));
    if end <= start {
        return Err("the range is empty".into());
    }
    Ok(Some((start, end)))
}

impl IpcState {
    /// Renders the project from 0 to the end of its last clip plus one second, at the project's
    /// sample rate, into a 32-bit float stereo WAV at `path` (`.wav` is added when it has no
    /// extension); returns the path written. The render runs offline on its own plan: neither
    /// the audio engine nor the control lock is held while it works.
    pub fn export_wav(&self, path: &Path) -> Result<String, String> {
        let options = ExportOptions {
            path: path.to_string_lossy().into_owned(),
            normalize: None,
            format: ExportFormat::Wav32f,
            scope: ExportScope::Mix,
            range: None,
        };
        self.export_mix(&options).map(|result| result.path)
    }

    /// Like [`export_wav`](Self::export_wav) with options: the scope and the format of
    /// [`ExportOptions`], and with `normalize` the mix is scaled to `target_lufs` integrated
    /// loudness, or by less when that would put its true peak over `true_peak_ceiling_db` (a
    /// plain gain: nothing is limited). Stems all get the gain computed for their sum, so they
    /// still add up to it, and existing stem files are never replaced. A stem export that fails
    /// leaves no stem behind; an integer format is refused when a stem would clip. Answers where the files
    /// went, what normalisation did and the measurements of the mix. A lookahead limiter's
    /// latency is compensated, so the file starts where the chosen material does.
    pub fn export_mix(&self, options: &ExportOptions) -> Result<ExportResult, String> {
        if let Some(normalize) = &options.normalize
            && !(normalize.target_lufs.is_finite() && normalize.true_peak_ceiling_db.is_finite())
        {
            return Err("the loudness target and the ceiling must be numbers".into());
        }
        let (mut project, ctx) = super::lock(&self.control).offline_snapshot();
        let rate = project.settings.sample_rate;
        let range = chosen_range(&project, options)?;
        if options.scope == ExportScope::Stems {
            project = without_master_processing(&project);
        }
        let frames = usize::try_from(export_frames(&project)).unwrap_or(usize::MAX);
        // The mix has a context of its own, so its plugin instances are gone before the stems
        // make theirs.
        let mix_ctx = ctx.for_offline();
        let mut mix = match range {
            Some((start, end)) => render_range(&project, &mix_ctx, MixerRef::Master, start, end),
            None => render_project(&project, &mix_ctx, frames),
        }
        .map_err(|error| error.to_string())?;
        drop(mix_ctx);
        let normalization = options
            .normalize
            .map(|normalize| scale(&mut mix, rate, normalize));
        let path = export_path(Path::new(&options.path), options.format);
        let mut files = Vec::new();
        if options.scope == ExportScope::Stems {
            let gain = normalization
                .as_ref()
                .map_or(1.0, |n| 10_f64.powf(n.gain_db / 20.0) as f32);
            let stems: Vec<(MixerRef, PathBuf)> = stem_strips(&project)
                .into_iter()
                .enumerate()
                .map(|(i, strip)| {
                    let name = strip_name(&project, strip);
                    (strip, stem_path(&path, i + 1, &name))
                })
                .collect();
            if stems.is_empty() {
                return Err("there are no tracks or buses to export as stems".into());
            }
            if let Some((_, taken)) = stems.iter().find(|(_, file)| file.exists()) {
                return Err(format!(
                    "{} already exists; choose another name",
                    taken.display()
                ));
            }
            // One stem at a time: only its samples are held beside the mix.
            let mut written = Vec::new();
            let outcome = stems.into_iter().try_for_each(|(strip, file)| {
                // A plugin keeps its tail between renders: every file gets fresh instances.
                let mut stem = render_strip(&project, &ctx.for_offline(), strip, frames)
                    .map_err(|error| error.to_string())?;
                stem.iter_mut().for_each(|sample| *sample *= gain);
                if options.format != ExportFormat::Wav32f
                    && stem.iter().any(|sample| sample.abs() > 1.0)
                {
                    return Err(format!(
                        "the stem {} peaks above 0 dBFS and an integer format would clip it; \
                         export the stems as 32-bit float WAV, or lower the levels",
                        strip_name(&project, strip)
                    ));
                }
                write_audio(&file, rate, &stem, options.format)?;
                written.push(file);
                Ok(())
            });
            // A partial set would look like a result and block the next try: remove what this
            // call wrote (none of these files existed before it).
            if let Err(error) = outcome {
                for file in &written {
                    let _ = std::fs::remove_file(file);
                }
                return Err(error);
            }
            files.extend(written.iter().map(|f| f.to_string_lossy().into_owned()));
        } else {
            write_audio(&path, rate, &mix, options.format)?;
            files.push(path.to_string_lossy().into_owned());
        }
        Ok(ExportResult {
            path: files[0].clone(),
            files,
            tail_frames: if range.is_some() {
                0
            } else {
                u64::from(TAIL_SECONDS) * u64::from(rate)
            },
            sample_rate: rate,
            frames: (mix.len() / 2) as u64,
            normalization: normalization.map(super::analysis::normalization_report),
            analysis: super::analysis::report(MixerRef::Master, 0, &analyze(&mix, rate)),
        })
    }
}

/// Normalises `mix` as `options` ask.
fn scale(mix: &mut [f32], rate: u32, options: NormalizeOptions) -> Normalization {
    normalize(mix, rate, options.target_lufs, options.true_peak_ceiling_db)
}
