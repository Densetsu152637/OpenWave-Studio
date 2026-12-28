//! WAV export writes 16-bit, 24-bit and 32-bit float files whose header and samples match the
//! choice. Run with `cargo test -p ow-media --test export_wav_formats`.

use ow_media::export::{SampleFormat, write_wav};

/// Stereo: values on and off the integer grids, full scale and beyond.
const SAMPLES: [f32; 10] = [
    0.0,
    0.5,
    -0.5,
    1.0,
    -1.0,
    1.5,
    -1.5,
    0.250_015_26,
    -0.000_000_2,
    0.999,
];

#[test]
fn integer_formats_have_the_chosen_depth_and_rounded_clipped_samples() {
    let dir = tempfile::tempdir().unwrap();
    for (format, bits) in [(SampleFormat::Int16, 16_u16), (SampleFormat::Int24, 24)] {
        let path = dir.path().join(format!("{bits}.wav"));
        write_wav(&path, 44_100, 2, &SAMPLES, format).unwrap();
        let mut reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.bits_per_sample, bits);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);
        assert_eq!((spec.channels, spec.sample_rate), (2, 44_100));
        let full = 1_i32 << (bits - 1);
        let read: Vec<i32> = reader.samples::<i32>().map(Result::unwrap).collect();
        let expected: Vec<i32> = SAMPLES
            .iter()
            .map(|s| ((f64::from(*s) * f64::from(full)).round() as i32).clamp(-full, full - 1))
            .collect();
        assert_eq!(read, expected, "{bits} bit");
        assert_eq!(
            &read[1..7],
            &[full / 2, -full / 2, full - 1, -full, full - 1, -full]
        );
    }
}

#[test]
fn float_format_keeps_every_sample_bit_for_bit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("float.wav");
    write_wav(&path, 96_000, 2, &SAMPLES, SampleFormat::Float32).unwrap();
    let mut reader = hound::WavReader::open(&path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.bits_per_sample, 32);
    assert_eq!(spec.sample_format, hound::SampleFormat::Float);
    assert_eq!((spec.channels, spec.sample_rate), (2, 96_000));
    let read: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
    assert_eq!(read, SAMPLES);
}

#[test]
fn a_failed_write_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing").join("mix.wav");
    assert!(write_wav(&path, 48_000, 2, &SAMPLES, SampleFormat::Int16).is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
