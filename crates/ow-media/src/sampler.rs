//! What a `builtin.sampler` device plays, as the project stores it, and the file work around it.
//!
//! The sampler's program is saved in the device's state as one chunk of format
//! [`STATE_FORMAT`]: [`SamplerState`] as JSON. It keeps the SFZ text the program is built from
//! (a single sample is a one-region SFZ written by [`single_sample_sfz`]) and, for every sample
//! path that text names, the project media item holding that sample ([`SampleRef`]). Samples
//! are imported into the media pool like audio files, so a project carrying a sampler stays
//! portable: opening it elsewhere finds the samples inside the bundle.
//!
//! Building the program ([`build_program`]) parses the SFZ again and asks a loader for each
//! sample's audio; the engine does that while it compiles, on the control thread. A sample that
//! cannot be loaded silences only its zones and is reported, never fatal.
//!
//! A `builtin.drum` (drum machine) stores its pads the same way, in the same chunk format:
//! its state's source is [`SamplerSource::Drum`], listing which sample each pad plays, and
//! [`drum_sfz`] writes the SFZ text of those pads (one one-shot region on each pad's key,
//! [`pad_key`]). [`set_pad`] and [`clear_pad`] change one pad of a state and rewrite the
//! rest, so loading a pad keeps the others.
//!
//! [`read_wav_sampler_info`] reads a WAV file's `smpl` chunk (root key and first forward loop),
//! which the import into the pool does not keep (the pool stores 32-bit float WAVs), so the
//! loop is recorded in the [`SampleRef`] instead.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

use ow_dsp::instruments::drum::{PADS, pad_key};
use ow_dsp::instruments::sampler::sfz;
use ow_dsp::instruments::sampler::{Program, SampleData, ZoneEnvelope};
use serde::{Deserialize, Serialize};

/// The `StateChunk::format` of a sampler's program.
pub const STATE_FORMAT: &str = "builtin.sampler";

/// Version of [`SamplerState`] this build writes and reads.
pub const STATE_VERSION: u32 = 1;

/// Largest SFZ file a load reads, in bytes.
pub const MAX_SFZ_BYTES: u64 = 4 << 20;

/// Where a sampler's program came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SamplerSource {
    /// An SFZ file (its path when it was loaded, for display only).
    Sfz {
        /// The file the user loaded.
        path: String,
    },
    /// One sample mapped across the keyboard from a root key.
    Sample {
        /// The key the sample plays at its recorded pitch.
        root_key: u8,
        /// Plays to its end whatever the key does (drum hits); otherwise the note-off
        /// releases it.
        one_shot: bool,
    },
    /// A drum machine's pads, each one sample on its pad's key (stage 18).
    Drum {
        /// The pads that hold a sample, in pad order.
        pads: Vec<DrumPad>,
    },
}

/// One loaded pad of a drum machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrumPad {
    /// The pad, 0 to 15.
    pub pad: u8,
    /// The sample's path as the state's [`SampleRef`] names it.
    pub path: String,
    /// The sample's display name.
    pub name: String,
    /// Plays to its end whatever the key does (the default for drums); otherwise the
    /// note-off releases it.
    pub one_shot: bool,
}

/// A sample the SFZ text names and the project media item that holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SampleRef {
    /// The path as the SFZ map lists it (`default_path` applied).
    pub path: String,
    /// The media item (`MediaId`) holding the sample.
    pub media: u64,
    /// The file name, for display.
    pub name: String,
    /// The loop stored in the original file, first and last frame inclusive, at the media
    /// item's sample rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_points: Option<[u64; 2]>,
    /// The sample rate of the original file. The SFZ's frame opcodes (`offset`, `end`,
    /// `loop_start`, `loop_end`) count frames of that file, so a program played at another
    /// rate scales them. `None` (older states, or an unreadable header): the media item's
    /// rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_rate: Option<u32>,
}

/// The zones at a glance, for panels and tools.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SamplerSummary {
    /// Zones that play: regions whose sample was imported (regions of missing samples are
    /// left out).
    pub zones: usize,
    /// Lowest and highest key any zone covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<[u8; 2]>,
}

/// A sampler's saved program.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SamplerState {
    /// [`STATE_VERSION`].
    pub version: u32,
    /// Display name (the SFZ or sample file name).
    pub name: String,
    /// Where it came from.
    pub source: SamplerSource,
    /// The SFZ text the program is built from.
    pub sfz: String,
    /// The samples the text names that were imported.
    pub samples: Vec<SampleRef>,
    /// Sample paths the text names that could not be imported when it was loaded.
    #[serde(default)]
    pub missing: Vec<String>,
    /// What the SFZ reader and the import skipped, one line each.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The zones at a glance.
    #[serde(default)]
    pub summary: SamplerSummary,
}

impl SamplerState {
    /// The JSON bytes stored (base64-encoded) in the device's state chunk.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Reads [`to_bytes`](Self::to_bytes); `None` for damaged bytes or a newer version.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let state: Self = serde_json::from_slice(bytes).ok()?;
        (1..=STATE_VERSION)
            .contains(&state.version)
            .then_some(state)
    }

    /// The media item ids the program uses.
    pub fn media(&self) -> impl Iterator<Item = u64> + '_ {
        self.samples.iter().map(|s| s.media)
    }
}

/// The summary of the zones `text` maps whose sample `available` accepts (by the path the SFZ
/// map lists), parsed without loading anything. Silent regions (`end=0`) count: they choke.
pub fn summarize(text: &str, available: impl Fn(&str) -> bool) -> SamplerSummary {
    let map = sfz::parse(text);
    let playing: Vec<_> = map
        .regions
        .iter()
        .filter(|r| r.zone.silent || r.sample.starts_with('*') || available(&r.sample))
        .collect();
    let keys = playing.iter().fold(None, |acc: Option<[u8; 2]>, r| {
        let (lo, hi) = (
            r.zone.lokey.min(r.zone.hikey),
            r.zone.hikey.max(r.zone.lokey),
        );
        Some(acc.map_or([lo, hi], |[a, b]| [a.min(lo), b.max(hi)]))
    });
    SamplerSummary {
        zones: playing.len(),
        keys,
    }
}

/// The SFZ text of one sample (`path`, as a [`SampleRef`] names it) across every key, at its
/// recorded pitch on `root_key`. A one-shot plays to its end; otherwise it sustains (looping
/// when the file carries a loop) until the note-off. Its envelope is the device's: a program
/// of [`SamplerSource::Sample`] is built without the SFZ envelope defaults.
pub fn single_sample_sfz(path: &str, root_key: u8, one_shot: bool) -> String {
    let play = if one_shot { " loop_mode=one_shot" } else { "" };
    format!(
        "// One sample across the keyboard, written by OpenWave Studio.\n\
         <region> lokey=0 hikey=127 pitch_keycenter={}{play} sample={path}\n",
        root_key.min(127)
    )
}

/// The SFZ text of a drum machine's `pads`: one region on each pad's key, at its recorded
/// pitch there (the pad's Tune parameter moves it), one-shot unless the pad says otherwise.
/// Pads outside 0 to 15 are skipped.
pub fn drum_sfz(pads: &[DrumPad]) -> String {
    let mut text = String::from("// Drum machine pads, written by OpenWave Studio.\n");
    for pad in pads.iter().filter(|p| usize::from(p.pad) < PADS) {
        let key = pad_key(usize::from(pad.pad));
        let play = if pad.one_shot {
            " loop_mode=one_shot"
        } else {
            ""
        };
        text.push_str(&format!(
            "<region> lokey={key} hikey={key} pitch_keycenter={key} pitch_keytrack=0{play} sample={}\n",
            pad.path
        ));
    }
    text
}

/// The path a drum state gives the sample of pad `pad` named `file`: unique per pad, and
/// free of what would end the SFZ value early.
pub fn pad_sample_path(pad: u8, file: &str) -> String {
    let safe: String = file
        .chars()
        .map(|c| {
            if c.is_control() || "=<>\\/".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = safe.trim();
    let safe = if safe.is_empty() || safe.starts_with('*') {
        "sample.wav"
    } else {
        safe
    };
    format!("pad{}-{safe}", u32::from(pad) + 1)
}

/// The pads of `state` when it is a drum state (empty otherwise).
pub fn drum_pads(state: Option<&SamplerState>) -> Vec<DrumPad> {
    match state.map(|s| &s.source) {
        Some(SamplerSource::Drum { pads }) => pads.clone(),
        _ => Vec::new(),
    }
}

/// `state` (a drum state, or `None`/another kind of state for an empty drum machine) with
/// pad `pad` playing `sample` (`sample.path` should come from [`pad_sample_path`]). The other
/// pads, their samples and their warnings are kept; the summary is recomputed.
pub fn set_pad(
    state: Option<&SamplerState>,
    pad: u8,
    sample: SampleRef,
    one_shot: bool,
) -> SamplerState {
    let mut pads = drum_pads(state);
    let mut samples: Vec<SampleRef> = state
        .filter(|s| matches!(s.source, SamplerSource::Drum { .. }))
        .map(|s| s.samples.clone())
        .unwrap_or_default();
    pads.retain(|p| p.pad != pad);
    pads.push(DrumPad {
        pad,
        path: sample.path.clone(),
        name: sample.name.clone(),
        one_shot,
    });
    pads.sort_by_key(|p| p.pad);
    samples.retain(|s| s.path != sample.path);
    samples.push(sample);
    drum_state(state, pads, samples)
}

/// `state` with pad `pad` empty; `None` when no pad is left (the device plays nothing).
pub fn clear_pad(state: Option<&SamplerState>, pad: u8) -> Option<SamplerState> {
    let mut pads = drum_pads(state);
    pads.retain(|p| p.pad != pad);
    if pads.is_empty() {
        return None;
    }
    let samples = state.map(|s| s.samples.clone()).unwrap_or_default();
    Some(drum_state(state, pads, samples))
}

/// A drum state of `pads` over `samples` (samples no pad names are dropped).
fn drum_state(
    previous: Option<&SamplerState>,
    pads: Vec<DrumPad>,
    mut samples: Vec<SampleRef>,
) -> SamplerState {
    samples.retain(|s| pads.iter().any(|p| p.path == s.path));
    let sfz = drum_sfz(&pads);
    let summary = summarize(&sfz, |path| samples.iter().any(|s| s.path == path));
    let keep = |list: Option<&Vec<String>>| list.cloned().unwrap_or_default();
    let drum = previous.filter(|s| matches!(s.source, SamplerSource::Drum { .. }));
    SamplerState {
        version: STATE_VERSION,
        name: "Drum kit".into(),
        source: SamplerSource::Drum { pads },
        sfz,
        samples,
        missing: keep(drum.map(|s| &s.missing)),
        warnings: keep(drum.map(|s| &s.warnings)),
        summary,
    }
}

/// Builds the program `state` describes for playback at `rate`. `load` returns a sample's
/// audio (already at `rate`, with its loop applied) or why it cannot. The SFZ's frame opcodes
/// are scaled from each sample's [`SampleRef::source_rate`] (else `media_rate(sample)`, the
/// rate its media item stores) to `rate`. Returns the program, every warning and the media
/// items that failed to load (their zones are dropped; the rest plays).
pub fn build_program<F, R>(
    state: &SamplerState,
    rate: u32,
    media_rate: R,
    mut load: F,
) -> (Program, Vec<String>, Vec<u64>)
where
    F: FnMut(&SampleRef) -> Result<Arc<SampleData>, String>,
    R: Fn(&SampleRef) -> Option<u32>,
{
    let mut failed = Vec::new();
    let mut map = sfz::parse(&state.sfz);
    // Single samples and drum pads follow the device's envelope parameters.
    let single = matches!(
        state.source,
        SamplerSource::Sample { .. } | SamplerSource::Drum { .. }
    );
    for region in &mut map.regions {
        if single {
            // A single sample follows the device's Attack, Decay, Sustain and Release.
            region.zone.envelope = ZoneEnvelope::default();
        }
        let from = state
            .samples
            .iter()
            .find(|s| s.path == region.sample)
            .and_then(|s| s.source_rate.or_else(|| media_rate(s)));
        if let Some(from) = from {
            scale_frames(&mut region.zone, from, rate);
        }
    }
    let built = map.into_program(|path| {
        let Some(sample) = state.samples.iter().find(|s| s.path == path) else {
            return Err("it was not imported".to_owned());
        };
        load(sample).inspect_err(|_| {
            if !failed.contains(&sample.media) {
                failed.push(sample.media);
            }
        })
    });
    match built {
        Ok((program, warnings)) => (
            program,
            warnings.iter().map(ToString::to_string).collect(),
            failed,
        ),
        Err(error) => (Program::empty(), vec![error.to_string()], failed),
    }
}

/// A sample's audio as the sampler plays it: up to two channels (more are dropped), the loop
/// (at `rate`, the rate the audio is at) applied.
pub fn sample_data(
    channels: &[Vec<f32>],
    rate: u32,
    loop_points: Option<[u64; 2]>,
) -> Result<SampleData, String> {
    let kept: Vec<Vec<f32>> = channels.iter().take(2).cloned().collect();
    let data = SampleData::new(kept, rate as f32).map_err(|e| e.to_string())?;
    Ok(match loop_points {
        Some([start, end]) => data.with_loop(start, end),
        None => data,
    })
}

/// Scales `zone`'s frame positions (`offset`, `end`, `loop_start`, `loop_end`; ends inclusive)
/// from `from` frames per second to `to`.
fn scale_frames(zone: &mut ow_dsp::instruments::sampler::Zone, from: u32, to: u32) {
    if from == to || from == 0 {
        return;
    }
    let ratio = f64::from(to) / f64::from(from);
    let start = |frame: u64| (frame as f64 * ratio).round() as u64;
    let last = |frame: u64| ((frame as f64 + 1.0) * ratio).round().max(1.0) as u64 - 1;
    zone.offset = start(zone.offset);
    zone.end = zone.end.map(last);
    zone.loop_start = zone.loop_start.map(start);
    zone.loop_end = zone.loop_end.map(last);
}

/// Scales a loop from one sample rate to another (an import resamples the audio).
pub fn scale_loop(loop_points: [u64; 2], from: u32, to: u32) -> [u64; 2] {
    if from == to || from == 0 {
        return loop_points;
    }
    let scale = |frame: u64| (frame as f64 * f64::from(to) / f64::from(from)).round() as u64;
    [scale(loop_points[0]), scale(loop_points[1])]
}

/// What a WAV file's `smpl` chunk says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SamplerInfo {
    /// The sample rate of the file.
    pub sample_rate: u32,
    /// The MIDI key the sample plays at its recorded pitch.
    pub root_key: Option<u8>,
    /// The first forward loop, first and last frame inclusive.
    pub loop_points: Option<[u64; 2]>,
}

/// Reads the `fmt ` rate and the `smpl` chunk of the WAV file at `path`. Anything that is not
/// a readable RIFF WAVE file, or has no `smpl` chunk, answers `None`; this never fails an
/// import.
pub fn read_wav_sampler_info(path: &Path) -> Option<SamplerInfo> {
    read_riff(path).ok().flatten()
}

fn read_riff(path: &Path) -> io::Result<Option<SamplerInfo>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut header = [0_u8; 12];
    file.read_exact(&mut header)?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Ok(None);
    }
    let mut info = SamplerInfo::default();
    let mut found = false;
    let mut at = 12_u64;
    // At most 64 chunks: a damaged file cannot keep the reader busy.
    for _ in 0..64 {
        if at + 8 > len {
            break;
        }
        file.seek(SeekFrom::Start(at))?;
        let mut chunk = [0_u8; 8];
        file.read_exact(&mut chunk)?;
        let size = u64::from(u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]));
        let id = &chunk[0..4];
        if id == b"fmt " && size >= 8 {
            let mut fmt = [0_u8; 8];
            file.read_exact(&mut fmt)?;
            info.sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
        } else if id == b"smpl" && size >= 36 {
            let mut body = vec![0_u8; size.min(36 + 24 * 16) as usize];
            file.read_exact(&mut body)?;
            let word =
                |i: usize| u32::from_le_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]);
            let unity = word(12);
            info.root_key = u8::try_from(unity).ok().filter(|k| *k <= 127);
            let loops = word(28) as usize;
            for n in 0..loops.min((body.len() - 36) / 24) {
                let base = 36 + n * 24;
                let (kind, start, end) = (word(base + 4), word(base + 8), word(base + 12));
                if kind == 0 && end > start {
                    info.loop_points = Some([u64::from(start), u64::from(end)]);
                    break;
                }
            }
            found = true;
        }
        at += 8 + size + (size & 1);
    }
    Ok(found.then_some(info))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(sfz: &str, samples: Vec<SampleRef>) -> SamplerState {
        SamplerState {
            version: STATE_VERSION,
            name: "test".into(),
            source: SamplerSource::Sfz {
                path: "test.sfz".into(),
            },
            sfz: sfz.into(),
            samples,
            missing: vec![],
            warnings: vec![],
            summary: summarize(sfz, |_| true),
        }
    }

    fn sample(path: &str, media: u64) -> SampleRef {
        SampleRef {
            path: path.into(),
            media,
            name: path.into(),
            loop_points: None,
            source_rate: None,
        }
    }

    #[test]
    fn sampler_state_round_trips_and_refuses_newer_versions() {
        let s = state(
            "<region> sample=a.wav lokey=40 hikey=50",
            vec![sample("a.wav", 7)],
        );
        assert_eq!(SamplerState::from_bytes(&s.to_bytes()), Some(s.clone()));
        assert_eq!(s.summary.keys, Some([40, 50]));
        let newer = SamplerState {
            version: STATE_VERSION + 1,
            ..s
        };
        assert_eq!(SamplerState::from_bytes(&newer.to_bytes()), None);
        assert_eq!(SamplerState::from_bytes(b"not json"), None);
    }

    #[test]
    fn sampler_program_loads_what_exists_and_reports_the_rest() {
        let s = state(
            "<region> sample=a.wav key=60 <region> sample=b.wav key=62 <region> sample=c.wav key=64",
            vec![sample("a.wav", 1), sample("b.wav", 2)],
        );
        let (program, warnings, failed) = build_program(
            &s,
            48_000,
            |_| None,
            |r| {
                if r.media == 1 {
                    Ok(Arc::new(
                        sample_data(&[vec![0.5; 10]], 48_000, None).unwrap(),
                    ))
                } else {
                    Err("gone".into())
                }
            },
        );
        assert_eq!(program.zones().len(), 1);
        assert_eq!(failed, [2]);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("c.wav") && w.contains("not imported"))
        );
    }

    #[test]
    fn sampler_frame_opcodes_scale_from_the_file_rate_to_the_engine_rate() {
        // An SFZ written for a 44.1 kHz file, played from a 48 kHz project at 48 kHz.
        let mut low = sample("a.wav", 1);
        low.source_rate = Some(44_100);
        let s = state(
            "<region> sample=a.wav loop_mode=loop_continuous loop_start=441 loop_end=44099 \
             offset=4410 end=44099",
            vec![low],
        );
        let (program, warnings, _) = build_program(
            &s,
            48_000,
            |_| Some(48_000),
            |_| {
                Ok(Arc::new(
                    sample_data(&[vec![0.0; 48_000]], 48_000, None).unwrap(),
                ))
            },
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let zone = program.zones()[0];
        assert_eq!((zone.loop_start, zone.loop_end), (Some(480), Some(47_999)));
        assert_eq!((zone.offset, zone.end), (4_800, Some(47_999)));
        // Without a recorded file rate the media item's rate counts: here the same, no change.
        let s = state("<region> sample=a.wav offset=441", vec![sample("a.wav", 1)]);
        let (program, _, _) = build_program(
            &s,
            48_000,
            |_| Some(48_000),
            |_| {
                Ok(Arc::new(
                    sample_data(&[vec![0.0; 1000]], 48_000, None).unwrap(),
                ))
            },
        );
        assert_eq!(program.zones()[0].offset, 441);
    }

    #[test]
    fn sampler_summary_counts_only_zones_whose_sample_is_there() {
        let text = "<region> sample=a.wav key=40 <region> sample=b.wav key=70 \
                    <region> sample=*silence key=50 end=-1";
        let summary = summarize(text, |path| path == "a.wav");
        assert_eq!((summary.zones, summary.keys), (2, Some([40, 50])));
    }

    #[test]
    fn sampler_single_sample_sfz_maps_every_key() {
        let text = single_sample_sfz("My Kick.wav", 36, true);
        let map = sfz::parse(&text);
        assert!(map.warnings.is_empty(), "{:?}", map.warnings);
        let zone = map.regions[0].zone;
        assert_eq!(map.regions[0].sample, "My Kick.wav");
        assert_eq!((zone.lokey, zone.hikey, zone.keycenter), (0, 127, 36));
        assert_eq!(
            zone.loop_mode,
            Some(ow_dsp::instruments::sampler::LoopMode::OneShot)
        );
        let sustained = sfz::parse(&single_sample_sfz("pad.wav", 60, false)).regions[0].zone;
        assert_eq!(sustained.loop_mode, None);
        // Built as a single sample, the zone takes the device's envelope.
        let single = SamplerState {
            source: SamplerSource::Sample {
                root_key: 60,
                one_shot: false,
            },
            ..state(
                &single_sample_sfz("pad.wav", 60, false),
                vec![sample("pad.wav", 1)],
            )
        };
        let (program, _, _) = build_program(
            &single,
            48_000,
            |_| None,
            |_| {
                Ok(Arc::new(
                    sample_data(&[vec![0.5; 10]], 48_000, None).unwrap(),
                ))
            },
        );
        assert_eq!(program.zones()[0].envelope, ZoneEnvelope::default());
    }

    #[test]
    fn drum_pads_set_and_clear_keep_the_other_pads() {
        let kick = sample(&pad_sample_path(0, "kick.wav"), 5);
        let snare = sample(&pad_sample_path(1, "snare=1.wav"), 6);
        assert_eq!(snare.path, "pad2-snare_1.wav");
        let one = set_pad(None, 0, kick.clone(), true);
        let two = set_pad(Some(&one), 1, snare.clone(), false);
        assert_eq!(drum_pads(Some(&two)).len(), 2);
        assert_eq!(two.samples, vec![kick.clone(), snare.clone()]);
        assert_eq!(two.summary.zones, 2);
        assert_eq!(two.summary.keys, Some([36, 37]));
        let map = sfz::parse(&two.sfz);
        assert_eq!(map.regions.len(), 2);
        let (first, second) = (&map.regions[0].zone, &map.regions[1].zone);
        assert_eq!((first.lokey, first.hikey, first.keycenter), (36, 36, 36));
        assert_eq!(first.keytrack, 0.0);
        assert_eq!(first.loop_mode, Some(ow_dsp::program::LoopMode::OneShot));
        assert_eq!(second.loop_mode, None);
        // Replacing a pad's sample drops the old one; the state round-trips.
        let other = sample(&pad_sample_path(0, "kick2.wav"), 7);
        let three = set_pad(Some(&two), 0, other.clone(), true);
        assert_eq!(three.samples, vec![snare.clone(), other]);
        assert_eq!(
            SamplerState::from_bytes(&three.to_bytes()),
            Some(three.clone())
        );
        // Clearing keeps the rest; clearing the last pad leaves nothing.
        let four = clear_pad(Some(&three), 0).unwrap();
        assert_eq!(four.samples, vec![snare]);
        assert!(clear_pad(Some(&four), 1).is_none());
        // A sampler's own (non-drum) state is not mistaken for pads.
        let sampler = state("<region> sample=a.wav", vec![sample("a.wav", 1)]);
        let five = set_pad(Some(&sampler), 3, kick, true);
        assert_eq!(drum_pads(Some(&five)).len(), 1);
        assert_eq!(five.samples.len(), 1);
    }

    #[test]
    fn sampler_reads_the_smpl_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("looped.wav");
        write_test_wav(&path, 44_100, 1000, Some((62, [100, 899])));
        let info = read_wav_sampler_info(&path).unwrap();
        assert_eq!(info.sample_rate, 44_100);
        assert_eq!(info.root_key, Some(62));
        assert_eq!(info.loop_points, Some([100, 899]));
        let plain = dir.path().join("plain.wav");
        write_test_wav(&plain, 48_000, 100, None);
        assert_eq!(read_wav_sampler_info(&plain), None);
        assert_eq!(read_wav_sampler_info(&dir.path().join("none.wav")), None);
        assert_eq!(scale_loop([100, 899], 44_100, 88_200), [200, 1798]);
    }

    /// A 16-bit mono WAV of `frames` frames, with a `smpl` chunk when `smpl` is given.
    pub(crate) fn write_test_wav(
        path: &Path,
        rate: u32,
        frames: u32,
        smpl: Option<(u32, [u32; 2])>,
    ) {
        let data_len = frames * 2;
        let mut bytes = Vec::new();
        let smpl_len = if smpl.is_some() { 8 + 60 } else { 0 };
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(4 + 24 + 8 + data_len + smpl_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for n in 0..frames {
            let v = ((n as f32 * 0.05).sin() * 8000.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        if let Some((root, [start, end])) = smpl {
            bytes.extend_from_slice(b"smpl");
            bytes.extend_from_slice(&60_u32.to_le_bytes());
            for word in [0, 0, 1_000_000_000 / rate, root, 0, 0, 0, 1, 0] {
                bytes.extend_from_slice(&u32::to_le_bytes(word));
            }
            for word in [0, 0, start, end, 0, 0] {
                bytes.extend_from_slice(&u32::to_le_bytes(word));
            }
        }
        std::fs::write(path, bytes).unwrap();
    }
}
