//! FLAC export round-trips: decoding the 16 and 24 bit output gives the rendered samples (at the
//! file's depth) sample-exactly. Run with `cargo test -p ow-media --test export_flac`.

use std::path::Path;

use ow_media::export::{SampleFormat, quantize, write_flac};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// The rate, channel count, bit depth and interleaved samples of the FLAC file at `path`.
fn decode(path: &Path) -> (u32, usize, u32, Vec<i32>) {
    let file = std::fs::File::open(path).unwrap();
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .unwrap()
        .audio()
        .unwrap()
        .clone();
    let bits = params.bits_per_sample.unwrap();
    let channels = params.channels.as_ref().unwrap().count();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .unwrap();
    let mut samples = Vec::new();
    while let Some(packet) = format.next_packet().unwrap() {
        if packet.track_id != id {
            continue;
        }
        let audio = decoder.decode(&packet).unwrap();
        let mut block: Vec<i32> = Vec::new();
        audio.copy_to_vec_interleaved(&mut block);
        // symphonia scales integers to the full 32 bits.
        samples.extend(block.iter().map(|s| s >> (32 - bits)));
    }
    (params.sample_rate.unwrap(), channels, bits, samples)
}

/// A stereo signal of `frames` frames with full-scale peaks and a noisy low part.
fn signal(frames: usize) -> Vec<f32> {
    let mut state = 0x1234_5678_u32;
    (0..frames * 2)
        .map(|i| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (state >> 8) as f32 / (1_u32 << 24) as f32 - 0.5;
            (i as f32 * 0.013).sin() * 0.8 + noise * 0.5
        })
        .collect()
}

#[test]
fn flac_round_trips_sample_exactly_at_16_and_24_bit() {
    let dir = tempfile::tempdir().unwrap();
    // Longer than several blocks and not a multiple of one.
    let audio = signal(20_011);
    for (format, bits) in [(SampleFormat::Int16, 16), (SampleFormat::Int24, 24)] {
        let path = dir.path().join(format!("{bits}.flac"));
        write_flac(&path, 48_000, 2, &audio, format).unwrap();
        let (rate, channels, depth, samples) = decode(&path);
        assert_eq!((rate, channels, depth), (48_000, 2, bits));
        let expected = quantize(&audio, bits as u16);
        assert_eq!(samples.len(), expected.len());
        assert_eq!(samples, expected, "{bits} bit");
    }
}

#[test]
fn flac_keeps_exact_lengths_around_the_block_size() {
    let dir = tempfile::tempdir().unwrap();
    for frames in [64, 100, 4096, 4097, 4159, 4160, 8193] {
        let audio = signal(frames);
        let path = dir.path().join(format!("{frames}.flac"));
        write_flac(&path, 44_100, 2, &audio, SampleFormat::Int16).unwrap();
        assert_eq!(decode(&path).3, quantize(&audio, 16), "{frames} frames");
    }
}

#[test]
fn flac_refuses_float() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.flac");
    assert!(write_flac(&path, 48_000, 2, &[0.0; 8], SampleFormat::Float32).is_err());
    assert!(!path.exists());
}

#[test]
fn flac_names_its_rate_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.flac");
    let audio = signal(4096);
    let error = write_flac(&path, 192_000, 2, &audio, SampleFormat::Int24).unwrap_err();
    assert!(error.contains("96 kHz"), "{error}");
    assert!(!path.exists());
    write_flac(&path, 96_000, 2, &audio, SampleFormat::Int24).unwrap();
}
