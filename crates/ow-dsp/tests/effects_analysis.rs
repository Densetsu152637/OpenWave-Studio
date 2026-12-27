//! Stage 20b: the eight-band parametric EQ (and its compatibility with projects saved with the
//! three-band EQ), the tuner, the spectrum analyzer and the readout interface they share.

use std::f64::consts::TAU;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use ow_dsp::effects::{eq, spectrum, tuner};
use ow_dsp::{Device, find};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: f32 = 48_000.0;

fn make(kind: &str, rate: f32) -> Box<dyn Device> {
    find(kind).expect("registered").create(rate, 4096)
}

/// A deterministic stereo test signal: three sines plus white noise from a fixed LCG.
fn test_signal(frames: usize) -> (Vec<f32>, Vec<f32>) {
    let mut seed = 0x1234_5678_u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(seed >> 8) / f64::from(1_u32 << 24) - 0.5
    };
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / f64::from(RATE);
        let tones = 0.2 * (TAU * 97.0 * t).sin()
            + 0.15 * (TAU * 1_210.0 * t).sin()
            + 0.1 * (TAU * 7_300.0 * t).sin();
        left.push((tones + 0.2 * noise()) as f32);
        right.push((0.5 * tones + 0.3 * noise()) as f32);
    }
    (left, right)
}

/// FNV-1a over the bit patterns of both channels.
fn fingerprint(left: &[f32], right: &[f32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for sample in left.iter().chain(right) {
        for byte in sample.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// Parameter sets a project saved with the three-band EQ (ids 0 to 8) can hold.
fn legacy_settings() -> Vec<(&'static str, Vec<(u32, f64)>)> {
    vec![
        ("defaults", vec![]),
        ("mid_boost", vec![(3, 440.0), (4, 6.0), (5, 1.0)]),
        (
            "all_bands",
            vec![
                (0, 150.0),
                (1, 6.0),
                (2, 0.9),
                (3, 1_200.0),
                (4, -8.0),
                (5, 2.5),
                (6, 6_000.0),
                (7, 4.0),
                (8, 0.6),
            ],
        ),
        (
            "extremes",
            vec![
                (0, 20.0),
                (1, -18.0),
                (2, 10.0),
                (3, 10_000.0),
                (4, 18.0),
                (5, 0.1),
                (6, 20_000.0),
                (7, -18.0),
                (8, 0.1),
            ],
        ),
    ]
}

fn legacy_render(settings: &[(u32, f64)]) -> (Vec<f32>, Vec<f32>) {
    let mut device = make(eq::KIND, RATE);
    for (id, value) in settings {
        device.set_param(*id, *value);
    }
    let (mut left, mut right) = test_signal(16_384);
    for (l, r) in left.chunks_mut(512).zip(right.chunks_mut(512)) {
        device.process(&mut [l, r], &[]);
    }
    (left, right)
}

/// Writes `tests/fixtures/legacy_eq.txt`. The fixture must come from the three-band EQ, so run
/// this on a checkout of fe1ad2c (the last commit with it) with this file copied into
/// `crates/ow-dsp/tests/` (everything above this test uses only API that existed there):
/// `OW_WRITE_LEGACY_EQ=1 cargo test -p ow-dsp --test effects_analysis write_legacy_eq_fixture
/// -- --ignored`, then copy the fixture back. Without the variable it does nothing.
#[test]
#[ignore = "fixture generator; run on fe1ad2c, see the doc comment"]
fn write_legacy_eq_fixture() {
    if std::env::var_os("OW_WRITE_LEGACY_EQ").is_none() {
        return;
    }
    let mut text = String::new();
    for (name, settings) in legacy_settings() {
        let (l, r) = legacy_render(&settings);
        text.push_str(&format!("{name} hash {}\n", fingerprint(&l, &r)));
        for i in (0..l.len()).step_by(97) {
            text.push_str(&format!("{name} {i} {:?} {:?}\n", l[i], r[i]));
        }
    }
    std::fs::write("tests/fixtures/legacy_eq.txt", text).unwrap();
}

/// Projects saved with the three-band EQ (parameters 0 to 8) render what they rendered before:
/// `tests/fixtures/legacy_eq.txt` holds every 97th frame of both channels and a fingerprint of
/// the whole render, made with the three-band code ([`write_legacy_eq_fixture`]). Samples must
/// match to within 1e-6; the fingerprint is compared and a mismatch reported, not asserted,
/// because the maths library (and so the last bit) can differ by platform.
#[test]
fn effects_eq_renders_three_band_projects_as_before() {
    let fixture = include_str!("fixtures/legacy_eq.txt");
    for (name, settings) in legacy_settings() {
        let (l, r) = legacy_render(&settings);
        let mut checked = 0;
        let mut hash = None;
        for line in fixture.lines() {
            let parts: Vec<&str> = line.split(' ').collect();
            if parts[0] != name {
                continue;
            }
            if parts[1] == "hash" {
                hash = Some(parts[2].parse::<u64>().unwrap());
                continue;
            }
            let i: usize = parts[1].parse().unwrap();
            let (el, er): (f32, f32) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert!(
                (l[i] - el).abs() <= 1e-6 && (r[i] - er).abs() <= 1e-6,
                "{name} frame {i}: ({}, {}) vs ({el}, {er})",
                l[i],
                r[i]
            );
            checked += 1;
        }
        assert!(checked > 150, "{name}: fixture has samples");
        if hash != Some(fingerprint(&l, &r)) {
            eprintln!("{name}: fingerprint differs from the fixture's (samples within 1e-6)");
        }
    }
}

fn sine(freq: f64, amplitude: f64, frames: usize, rate: f32) -> Vec<f32> {
    (0..frames)
        .map(|i| (amplitude * (TAU * freq * i as f64 / f64::from(rate)).sin()) as f32)
        .collect()
}

fn rms(signal: &[f32]) -> f64 {
    (signal.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / signal.len() as f64).sqrt()
}

/// Gain in decibels of `device` at `freq`, from a steady sine (the first half is discarded).
fn gain_db(device: &mut dyn Device, freq: f64, rate: f32) -> f64 {
    device.reset();
    let input = sine(freq, 0.25, rate as usize, rate);
    let (mut l, mut r) = (input.clone(), input.clone());
    device.process(&mut [&mut l, &mut r], &[]);
    let half = input.len() / 2;
    20.0 * (rms(&l[half..]) / rms(&input[half..])).log10()
}

/// An EQ with only band `band` (0 to 7) on, of type `kind`, at `freq`, `gain` and `q`; the
/// three default bands are switched off.
fn one_band(band: usize, kind: usize, freq: f64, gain: f64, q: f64, rate: f32) -> Box<dyn Device> {
    use eq::BandParam::*;
    let mut device = make(eq::KIND, rate);
    for b in 0..eq::BAND_COUNT {
        device.set_param(eq::param_id(b, On), 0.0);
    }
    device.set_param(eq::param_id(band, On), 1.0);
    device.set_param(eq::param_id(band, Type), kind as f64);
    device.set_param(eq::param_id(band, Freq), freq);
    device.set_param(eq::param_id(band, Gain), gain);
    device.set_param(eq::param_id(band, Q), q);
    device
}

#[test]
fn effects_eq_has_eight_bands_with_stable_ids() {
    let info = find(eq::KIND).unwrap();
    assert_eq!(info.params.len(), 41);
    let mut ids: Vec<u32> = info.params.iter().map(|p| p.id).collect();
    ids.sort_unstable();
    assert_eq!(ids, (0..=40).collect::<Vec<_>>(), "ids 0 to 40, no gaps");
    // The three-band ids keep their ranges and defaults.
    for (id, min, max, default) in [
        (0, 20.0, 2_000.0, 100.0),
        (1, -18.0, 18.0, 0.0),
        (2, 0.1, 10.0, 0.707),
        (3, 100.0, 10_000.0, 1_000.0),
        (4, -18.0, 18.0, 0.0),
        (5, 0.1, 10.0, 1.0),
        (6, 1_000.0, 20_000.0, 8_000.0),
        (7, -18.0, 18.0, 0.0),
        (8, 0.1, 10.0, 0.707),
    ] {
        let p = info.param(id).unwrap();
        assert_eq!((p.min, p.max, p.default), (min, max, default), "id {id}");
    }
    // Bands 1 to 3 default on, as low shelf, bell and high shelf; 4 to 8 off.
    for band in 0..eq::BAND_COUNT {
        let on = info.param(eq::param_id(band, eq::BandParam::On)).unwrap();
        assert_eq!(on.default, if band < 3 { 1.0 } else { 0.0 }, "band {band}");
        let (b, what) = eq::band_of(eq::param_id(band, eq::BandParam::Q)).unwrap();
        assert_eq!((b, what), (band, eq::BandParam::Q));
    }
    let types: Vec<f64> = (0..3)
        .map(|b| {
            info.param(eq::param_id(b, eq::BandParam::Type))
                .unwrap()
                .default
        })
        .collect();
    assert_eq!(types, [1.0, 2.0, 3.0]);
    assert_eq!(info.readout, ow_dsp::effects::spectrum::BANDS);
}

#[test]
fn effects_eq_band_types_respond_at_reference_frequencies() {
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for band in [3, 7] {
            // Bell: its gain at the centre, flat far away.
            let mut bell = one_band(band, 2, 1_000.0, 9.0, 1.0, rate);
            assert!(
                (gain_db(&mut *bell, 1_000.0, rate) - 9.0).abs() < 0.1,
                "bell {rate}"
            );
            assert!(gain_db(&mut *bell, 50.0, rate).abs() < 0.2);
            // Shelves: half the gain at the corner, all of it well beyond.
            let mut low = one_band(band, 1, 200.0, 12.0, 0.707, rate);
            assert!((gain_db(&mut *low, 200.0, rate) - 6.0).abs() < 0.1);
            assert!((gain_db(&mut *low, 20.0, rate) - 12.0).abs() < 0.2);
            let mut high = one_band(band, 3, 4_000.0, -10.0, 0.707, rate);
            assert!((gain_db(&mut *high, 4_000.0, rate) + 5.0).abs() < 0.1);
            assert!(gain_db(&mut *high, 100.0, rate).abs() < 0.1);
            // Cuts: -3 dB at the corner (Butterworth Q), 12 dB per octave beyond, gain ignored.
            let mut low_cut = one_band(band, 0, 400.0, 12.0, 0.707, rate);
            assert!((gain_db(&mut *low_cut, 400.0, rate) + 3.01).abs() < 0.1);
            assert!((gain_db(&mut *low_cut, 100.0, rate) + 24.1).abs() < 0.5);
            assert!(gain_db(&mut *low_cut, 8_000.0, rate).abs() < 0.1);
            let mut high_cut = one_band(band, 4, 2_000.0, 0.0, 0.707, rate);
            assert!((gain_db(&mut *high_cut, 2_000.0, rate) + 3.01).abs() < 0.1);
            assert!(gain_db(&mut *high_cut, 100.0, rate).abs() < 0.1);
            assert!(gain_db(&mut *high_cut, 8_000.0, rate) < -20.0);
            // Notch: deep at its frequency, flat an octave and more away.
            let mut notch = one_band(band, 5, 1_000.0, 0.0, 4.0, rate);
            assert!(gain_db(&mut *notch, 1_000.0, rate) < -40.0);
            assert!(gain_db(&mut *notch, 250.0, rate).abs() < 0.1);
            assert!(gain_db(&mut *notch, 4_000.0, rate).abs() < 0.1);
        }
    }
}

#[test]
fn effects_eq_bands_that_are_off_or_flat_are_transparent() {
    // Every band on but flat (shelves and bells at 0 dB): bit-exact.
    let mut device = make(eq::KIND, RATE);
    for band in 0..eq::BAND_COUNT {
        device.set_param(eq::param_id(band, eq::BandParam::On), 1.0);
        device.set_param(eq::param_id(band, eq::BandParam::Type), 2.0);
    }
    let input = sine(440.0, 0.5, 4_800, RATE);
    let (mut l, mut r) = (input.clone(), input.clone());
    device.process(&mut [&mut l, &mut r], &[]);
    assert_eq!(l, input);
    // A cut that is off does nothing; switched on it does.
    let mut cut = one_band(5, 0, 2_000.0, 0.0, 0.707, RATE);
    cut.set_param(eq::param_id(5, eq::BandParam::On), 0.0);
    assert_eq!(gain_db(&mut *cut, 200.0, RATE), 0.0);
    cut.set_param(eq::param_id(5, eq::BandParam::On), 1.0);
    assert!(gain_db(&mut *cut, 200.0, RATE) < -30.0);
}

#[test]
fn effects_eq_analyzer_reads_its_output_or_input() {
    use ow_dsp::effects::spectrum::{BANDS, FLOOR_DB, band_edge};
    let band_of = |hz: f64| (0..BANDS).find(|k| band_edge(k + 1) > hz).unwrap();
    // Bin 88 of the EQ analyzer's 4096-point FFT at 48 kHz: no scalloping loss.
    const TONE: f64 = 1_031.25;
    let k = band_of(TONE);
    let level = |analyzer: f64, analysing: bool| {
        let mut device = one_band(1, 2, TONE, -18.0, 1.0, RATE);
        device.set_param(eq::PARAM_ANALYZER, analyzer);
        device.set_analysis(analysing);
        let input = sine(TONE, 0.5, 24_000, RATE);
        let (mut l, mut r) = (input.clone(), input);
        device.process(&mut [&mut l, &mut r], &[]);
        let mut out = [0.0_f32; BANDS];
        device.readout(&mut out);
        (out[k], l)
    };
    let (pre, post, off) = (level(1.0, true).0, level(2.0, true).0, level(0.0, true).0);
    assert!((pre - -6.02).abs() < 0.5, "pre {pre}");
    assert!((post - (-6.02 - 18.0)).abs() < 0.5, "post {post}");
    assert_eq!(off, FLOOR_DB);
    // Nobody reading: nothing analysed, and the audio is the same.
    let (idle, idle_audio) = level(2.0, false);
    assert_eq!(idle, FLOOR_DB);
    assert_eq!(idle_audio, level(2.0, true).1);
}

#[test]
fn effects_tuner_and_spectrum_skip_analysis_while_nobody_reads() {
    for kind in [tuner::KIND, spectrum::KIND] {
        let mut device = make(kind, RATE);
        device.set_analysis(false);
        let input = sine(440.0, 0.3, 24_000, RATE);
        let words = find(kind).unwrap().readout;
        let quiet = readout_after(&mut *device, &input, words);
        let mut on = make(kind, RATE);
        let heard = readout_after(&mut *on, &input, words);
        assert_ne!(quiet, heard, "{kind}");
        if kind == tuner::KIND {
            assert_eq!(quiet[0], 0.0);
        } else {
            assert!(quiet.iter().all(|v| *v == spectrum::FLOOR_DB));
        }
        // Switched on, it measures again.
        device.set_analysis(true);
        let again = readout_after(&mut *device, &input, words);
        let loudest = |v: &[f32]| v.iter().copied().fold(f32::MIN, f32::max);
        if kind == tuner::KIND {
            assert_eq!((again[0], again[2]), (1.0, 69.0));
        } else {
            assert!(loudest(&again) > -20.0 && loudest(&heard) > -20.0);
        }
    }
}

/// Runs `device` over `input` (both channels) in 512-frame blocks and returns its readout.
fn readout_after(device: &mut dyn Device, input: &[f32], words: usize) -> Vec<f32> {
    let mut l = input.to_vec();
    let mut r = input.to_vec();
    for (a, b) in l.chunks_mut(512).zip(r.chunks_mut(512)) {
        device.process(&mut [a, b], &[]);
    }
    let mut out = vec![0.0; words];
    device.readout(&mut out);
    out
}

fn cents_between(a: f64, b: f64) -> f64 {
    1200.0 * (a / b).log2()
}

#[test]
fn effects_tuner_is_within_a_cent_on_sines_across_its_range() {
    for rate in [44_100.0, 48_000.0, 50_000.0, 88_200.0, 96_000.0, 192_000.0] {
        // E1 to C7, off-grid frequencies included.
        for hz in [
            41.2034, 55.0, 82.41, 110.0, 146.83, 220.0, 329.63, 440.0, 445.3, 523.25, 987.77,
            1_396.9, 2_093.0,
        ] {
            let mut device = make(tuner::KIND, rate);
            let input = sine(hz, 0.3, (rate * 0.5) as usize, rate);
            let out = readout_after(&mut *device, &input, tuner::READOUT_WORDS);
            assert_eq!(out[0], 1.0, "{hz} Hz at {rate}: detected");
            let error = cents_between(f64::from(out[1]), hz);
            assert!(
                error.abs() < 1.0,
                "{hz} Hz at {rate}: {} Hz, {error} cents",
                out[1]
            );
            let midi = 69.0 + 12.0 * (hz / 440.0).log2();
            assert_eq!(f64::from(out[2]), midi.round(), "{hz} Hz note");
            let cents = (midi - midi.round()) * 100.0;
            assert!(
                (f64::from(out[3]) - cents).abs() < 1.0,
                "{hz} Hz cents {}",
                out[3]
            );
            assert!(out[4] > 0.9, "clarity {}", out[4]);
        }
    }
}

#[test]
fn effects_tuner_follows_the_reference_passes_audio_and_ignores_silence() {
    let mut device = make(tuner::KIND, RATE);
    device.set_param(tuner::PARAM_REFERENCE, 442.0);
    let input = sine(442.0, 0.3, 24_000, RATE);
    let mut l = input.clone();
    let mut r = input.clone();
    device.process(&mut [&mut l, &mut r], &[]);
    assert_eq!(l, input, "pass-through is bit-exact");
    let mut out = [0.0; tuner::READOUT_WORDS];
    device.readout(&mut out);
    assert_eq!(out[2], 69.0);
    assert!(out[3].abs() < 1.0, "A4 at 442 Hz reads 0 cents: {}", out[3]);
    // Silence (and noise below the gate) detects nothing.
    let quiet = readout_after(&mut *make(tuner::KIND, RATE), &vec![0.0; 24_000], 6);
    assert_eq!(quiet[0], 0.0);
    assert_eq!(quiet[5], -120.0);
    // Mute silences the output and still measures.
    device.set_param(tuner::PARAM_OUTPUT, 1.0);
    let (mut l, mut r) = (input.clone(), input);
    device.process(&mut [&mut l, &mut r], &[]);
    assert!(l.iter().chain(&r).all(|s| *s == 0.0));
    device.readout(&mut out);
    assert_eq!(out[0], 1.0);
}

#[test]
fn effects_spectrum_peaks_in_the_band_of_a_sine_and_passes_audio() {
    let band_of = |hz: f64| {
        (0..spectrum::BANDS)
            .find(|k| spectrum::band_edge(k + 1) > hz)
            .unwrap()
    };
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for resolution in 0..spectrum::SIZES.len() {
            for hz in [250.0, 1_000.0, 3_150.0, 9_000.0] {
                let mut device = make(spectrum::KIND, rate);
                device.set_param(spectrum::PARAM_RESOLUTION, resolution as f64);
                let input = sine(hz, 0.5, (rate * 0.5) as usize, rate);
                let mut l = input.clone();
                let mut r = input.clone();
                device.process(&mut [&mut l, &mut r], &[]);
                assert_eq!(l, input, "pass-through is bit-exact");
                let mut out = [0.0; spectrum::BANDS];
                device.readout(&mut out);
                let peak = (0..spectrum::BANDS)
                    .max_by(|a, b| out[*a].total_cmp(&out[*b]))
                    .unwrap();
                let label = format!("{hz} Hz at {rate}, size {}", spectrum::SIZES[resolution]);
                assert_eq!(peak, band_of(hz), "{label}: peak band");
                assert!(
                    (out[peak] - -6.02).abs() < 1.5,
                    "{label}: level {}",
                    out[peak]
                );
                // Far from the tone the bands are far below it.
                let far = hz * 4.0;
                if far < spectrum::HIGH_HZ {
                    let level = out[band_of(far)];
                    assert!(level < -40.0, "{label}: {far} Hz band {level}");
                }
            }
        }
    }
    // Silence reads the floor; levels fall with the release after the tone stops.
    let mut device = make(spectrum::KIND, RATE);
    let mut out = [0.0; spectrum::BANDS];
    device.readout(&mut out);
    assert!(out.iter().all(|v| *v == spectrum::FLOOR_DB));
    let k = band_of(1_000.0);
    readout_after(&mut *device, &sine(1_000.0, 0.5, 24_000, RATE), 0);
    let loud = readout_after(&mut *device, &[], spectrum::BANDS)[k];
    let after = readout_after(&mut *device, &vec![0.0; 14_400], spectrum::BANDS)[k];
    assert!(
        after < loud - 10.0 && after > spectrum::FLOOR_DB,
        "{loud} then {after}"
    );
}

#[test]
fn effects_readouts_are_allocation_free_and_declared_by_the_measuring_devices() {
    for info in ow_dsp::all() {
        let expected = match info.kind {
            tuner::KIND => tuner::READOUT_WORDS,
            spectrum::KIND | eq::KIND => spectrum::BANDS,
            _ => 0,
        };
        assert_eq!(info.readout, expected, "{}", info.kind);
    }
    for info in [tuner::INFO, spectrum::INFO, eq::INFO] {
        let mut device = info.create(RATE, 512);
        let mut out = vec![0.0_f32; info.readout];
        let mut left = sine(220.0, 0.5, 512, RATE);
        let mut right = sine(330.0, 0.5, 512, RATE);
        for block in 0..200 {
            assert_no_alloc(|| {
                if block % 25 == 0 {
                    for param in info.params {
                        let t = f64::from(block % 7) / 6.0;
                        device.set_param(param.id, param.min + (param.max - param.min) * t);
                    }
                }
                if block % 100 == 99 {
                    device.reset();
                }
                device.process(&mut [&mut left, &mut right], &[]);
                device.readout(&mut out);
            });
            assert!(out.iter().all(|v| v.is_finite()), "{}", info.kind);
            left.iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
        }
    }
}
