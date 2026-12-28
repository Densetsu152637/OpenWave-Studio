//! Export encoders: interleaved `f32` audio to WAV (16-bit, 24-bit or 32-bit float) and FLAC
//! (16-bit or 24-bit, encoded by the Apache-2.0 `flacenc` crate).
//!
//! Integer output is rounded to the nearest step of `2^(bits - 1)` and clipped to the format's
//! range (no dither), see [`quantize`]. Every file is written next to its destination first and
//! renamed over it only once complete.

use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use flacenc::component::BitRepr;
use flacenc::constant::MIN_BLOCK_SIZE;
use flacenc::error::Verify;
use flacenc::source::{Context, Fill, FrameBuf};

/// The sample format of a written file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// 16-bit integer.
    Int16,
    /// 24-bit integer.
    Int24,
    /// 32-bit IEEE float (WAV only).
    Float32,
}

impl SampleFormat {
    /// Bits per sample.
    pub fn bits(self) -> u16 {
        match self {
            Self::Int16 => 16,
            Self::Int24 => 24,
            Self::Float32 => 32,
        }
    }
}

/// `samples` as signed integers of `bits` bits (16 or 24): full scale is `2^(bits - 1)`, values
/// beyond the range are clipped and a NaN becomes silence.
pub fn quantize(samples: &[f32], bits: u16) -> Vec<i32> {
    let full = f64::from(1_u32 << (bits - 1));
    samples
        .iter()
        // A float-to-integer cast turns NaN into 0.
        .map(|sample| (f64::from(*sample) * full).round().clamp(-full, full - 1.0) as i32)
        .collect()
}

/// Writes interleaved `samples` of `channels` channels at `rate` hertz as a WAV file.
pub fn write_wav(
    path: &Path,
    rate: u32,
    channels: u16,
    samples: &[f32],
    format: SampleFormat,
) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: format.bits(),
        sample_format: match format {
            SampleFormat::Float32 => hound::SampleFormat::Float,
            SampleFormat::Int16 | SampleFormat::Int24 => hound::SampleFormat::Int,
        },
    };
    replace(path, |temp| {
        let file = fs::File::create(temp).map_err(text)?;
        let mut writer = hound::WavWriter::new(BufWriter::new(file), spec).map_err(text)?;
        if format == SampleFormat::Float32 {
            for sample in samples {
                writer.write_sample(*sample).map_err(text)?;
            }
        } else {
            for sample in quantize(samples, format.bits()) {
                writer.write_sample(sample).map_err(text)?;
            }
        }
        writer.finalize().map_err(text)
    })
}

/// Writes interleaved `samples` of `channels` channels at `rate` hertz as a FLAC file of 16 or
/// 24 bits.
pub fn write_flac(
    path: &Path,
    rate: u32,
    channels: u16,
    samples: &[f32],
    format: SampleFormat,
) -> Result<(), String> {
    if format == SampleFormat::Float32 {
        return Err("FLAC holds 16-bit or 24-bit integers, not floats".into());
    }
    if rate > MAX_FLAC_RATE {
        return Err(format!(
            "FLAC export supports sample rates up to 96 kHz, not {rate} Hz; choose WAV"
        ));
    }
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, error)| format!("{error:?}"))?;
    let bytes = encode(
        &config,
        &quantize(samples, format.bits()),
        rate as usize,
        usize::from(channels),
        usize::from(format.bits()),
    )?;
    replace(path, |temp| fs::write(temp, &bytes).map_err(text))
}

/// The highest sample rate the FLAC encoder takes.
const MAX_FLAC_RATE: u32 = 96_000;

/// Frames per FLAC block, the last one aside.
const BLOCK: usize = 4096;

/// Encodes block by block so the last one is exactly as long as what is left.
/// `flacenc::encode_with_fixed_block_size` pads it with silence, which decoders play.
fn encode(
    config: &flacenc::error::Verified<flacenc::config::Encoder>,
    samples: &[i32],
    rate: usize,
    channels: usize,
    bits: usize,
) -> Result<Vec<u8>, String> {
    let debug = |error: &dyn std::fmt::Debug| format!("{error:?}");
    let frames = samples.len() / channels;
    if frames < MIN_BLOCK_SIZE {
        return Err(format!("FLAC needs at least {MIN_BLOCK_SIZE} frames"));
    }
    // The encoder takes no block under the minimum, the last one included: shorten the others
    // until what is left over is long enough (or nothing).
    let block = (MIN_BLOCK_SIZE..=BLOCK)
        .rev()
        .find(|block| {
            let rest = frames % block;
            rest == 0 || rest >= MIN_BLOCK_SIZE
        })
        .ok_or("no FLAC block size fits this length")?;
    let mut stream =
        flacenc::component::Stream::new(rate, channels, bits).map_err(|e| debug(&e))?;
    // Collects the MD5 of the whole signal.
    let mut context = Context::new(bits, channels, block);
    for (number, chunk) in samples.chunks(block * channels).enumerate() {
        let mut buffer =
            FrameBuf::with_size(channels, chunk.len() / channels).map_err(|e| debug(&e))?;
        buffer.fill_interleaved(chunk).map_err(|e| debug(&e))?;
        context.fill_interleaved(chunk).map_err(|e| debug(&e))?;
        let frame = flacenc::encode_fixed_size_frame(config, &buffer, number, stream.stream_info())
            .map_err(|e| debug(&e))?;
        stream.add_frame(frame);
    }
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream.write(&mut sink).map_err(|e| debug(&e))?;
    let mut bytes = sink.as_slice().to_vec();
    // The stream information follows "fLaC" and its block header: the block sizes are at bytes
    // 8 to 11 and the MD5 at 26 to 41. The encoder counts the short last block into the
    // smallest block size, which the format excludes, and leaves the digest empty.
    let block = u16::try_from(block.min(frames))
        .map_err(|e| debug(&e))?
        .to_be_bytes();
    bytes[8..10].copy_from_slice(&block);
    bytes[10..12].copy_from_slice(&block);
    bytes[26..42].copy_from_slice(&context.md5_digest());
    Ok(bytes)
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Runs `write` on a temporary file beside `path` and renames it over `path` when it succeeds.
fn replace(path: &Path, write: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".writing");
    let temp = PathBuf::from(temp);
    write(&temp)
        .and_then(|()| fs::rename(&temp, path).map_err(text))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
}
