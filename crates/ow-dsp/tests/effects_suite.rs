//! The stage 20a effects: delay, utility, gate, chorus, flanger, phaser, saturation, filter and
//! bitcrusher. Reference behaviour per effect, realtime safety and block-size independence.

use std::f64::consts::TAU;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use ow_dsp::effects::{
    bitcrusher, chorus, delay, filter, flanger, gate, phaser, saturation, utility,
};
use ow_dsp::{Device, ParamKind, find};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: f32 = 48_000.0;

const KINDS: [&str; 9] = [
    delay::KIND,
    utility::KIND,
    gate::KIND,
    chorus::KIND,
    flanger::KIND,
    phaser::KIND,
    saturation::KIND,
    filter::KIND,
    bitcrusher::KIND,
];

fn make(kind: &str, settings: &[(u32, f64)]) -> Box<dyn Device> {
    make_at(kind, settings, RATE)
}

fn make_at(kind: &str, settings: &[(u32, f64)], rate: f32) -> Box<dyn Device> {
    let mut device = find(kind).expect("registered").create(rate, 4096);
    for (id, value) in settings {
        device.set_param(*id, *value);
    }
    device
}

fn sine(freq: f64, amplitude: f64, frames: usize, rate: f32) -> Vec<f32> {
    (0..frames)
        .map(|i| (amplitude * (TAU * freq * i as f64 / f64::from(rate)).sin()) as f32)
        .collect()
}

/// Deterministic noise in -amplitude..amplitude.
fn noise(frames: usize, seed: u32, amplitude: f32) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((state >> 8) as f32 / 8_388_608.0 - 1.0) * amplitude
        })
        .collect()
}

fn impulse(frames: usize, amplitude: f32) -> Vec<f32> {
    let mut signal = vec![0.0; frames];
    signal[0] = amplitude;
    signal
}

fn run(device: &mut dyn Device, left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (left.to_vec(), right.to_vec());
    device.process(&mut [&mut l, &mut r], &[]);
    (l, r)
}

fn rms(signal: &[f32]) -> f64 {
    (signal.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / signal.len().max(1) as f64).sqrt()
}

/// Gain in decibels at `freq` from a steady sine (the first half is discarded).
fn gain_db(device: &mut dyn Device, freq: f64, rate: f32) -> f64 {
    let input = sine(freq, 0.1, rate as usize, rate);
    let (out, _) = run(device, &input, &input);
    let half = input.len() / 2;
    20.0 * (rms(&out[half..]) / rms(&input[half..])).log10()
}

/// Magnitude of the `harmonic`-th multiple of a 1 kHz tone (48 whole cycles per 4800 frames).
fn harmonic(signal: &[f32], harmonic: usize) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (i, s) in signal.iter().enumerate() {
        let angle = TAU * harmonic as f64 * 1_000.0 * i as f64 / f64::from(RATE);
        re += f64::from(*s) * angle.cos();
        im += f64::from(*s) * angle.sin();
    }
    2.0 * (re * re + im * im).sqrt() / signal.len() as f64
}

fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}

/// The index of the largest magnitude.
fn peak_at(signal: &[f32]) -> usize {
    signal
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .map_or(0, |(i, _)| i)
}

// ----- registration -----

#[test]
fn effects_suite_kinds_are_registered_with_valid_descriptors() {
    for kind in KINDS {
        let info = find(kind).expect("registered");
        assert!(!info.instrument, "{kind}");
        assert!(!info.sidechain && !info.programs, "{kind}");
        assert!(!info.params.is_empty());
        for (n, param) in info.params.iter().enumerate() {
            assert!(
                param.min <= param.default && param.default <= param.max,
                "{kind} {}",
                param.name
            );
            assert!(info.params[..n].iter().all(|p| p.id != param.id), "{kind}");
            assert!(!param.group.is_empty(), "{kind} {} has a group", param.name);
            if param.scale == ow_dsp::Scale::Log {
                assert!(param.min > 0.0);
            }
            if let ParamKind::Choice(options) = param.kind {
                assert_eq!(param.max as usize, options.len() - 1);
            }
        }
    }
}

#[test]
fn effects_suite_defaults_are_finite_and_loud_input_stays_bounded() {
    // Largest sensible peak for an input of 1.0 at any parameter setting: a feedback loop at
    // 95 % has a gain of at most 1 / (1 - 0.95) = 20; the others follow from their gain limits.
    let bound = |kind: &str| match kind {
        k if k == delay::KIND || k == flanger::KIND || k == phaser::KIND => 20.5,
        k if k == chorus::KIND => 2.0,
        k if k == saturation::KIND => 6.0,
        k if k == filter::KIND => 30.0,
        k if k == utility::KIND => 50.0,
        _ => 1.01,
    };
    for kind in KINDS {
        let info = find(kind).expect("registered");
        let input = noise(48_000, 7, 1.0);
        for variant in 0..3 {
            let mut device = info.create(RATE, 4096);
            for param in info.params {
                let value = match variant {
                    0 => param.default,
                    1 => param.min,
                    _ => param.max,
                };
                device.set_param(param.id, value);
            }
            let (l, r) = run(&mut *device, &input, &input);
            for s in l.iter().chain(&r) {
                assert!(
                    s.is_finite() && s.abs() < bound(kind),
                    "{kind} variant {variant}: {s}"
                );
            }
        }
    }
}

// ----- realtime safety and block independence -----

#[test]
fn effects_suite_never_allocates_while_processing_or_setting_parameters() {
    for kind in KINDS {
        let info = find(kind).expect("registered");
        let mut device = info.create(RATE, 512);
        let (mut l, mut r) = (noise(512, 1, 0.5), noise(512, 2, 0.5));
        for block in 0..100 {
            assert_no_alloc(|| {
                if block % 5 == 0 {
                    for param in info.params {
                        let t = f64::from((block / 5 + param.id as usize) as u32 % 7) / 6.0;
                        device.set_param(param.id, param.min + (param.max - param.min) * t);
                    }
                    device.set_transport(60.0 + f64::from(block as u32), block % 2 == 0);
                }
                device.process(&mut [&mut l, &mut r], &[]);
                device.latency_frames();
            });
            assert!(l.iter().chain(&r).all(|s| s.is_finite()), "{kind}");
            if block % 10 == 9 {
                assert_no_alloc(|| device.reset());
            }
        }
    }
}

fn render_in_blocks(kind: &str, block: usize) -> (Vec<f32>, Vec<f32>) {
    let info = find(kind).expect("registered");
    let mut device = info.create(RATE, 8192);
    for param in info.params {
        let value = match param.kind {
            ParamKind::Choice(options) => (options.len() - 1) as f64 * 0.5,
            ParamKind::Continuous => param.min + (param.max - param.min) * 0.6,
        };
        device.set_param(param.id, value);
    }
    device.set_transport(133.0, true);
    let mut left = noise(8192, 11, 0.4);
    let mut right = noise(8192, 12, 0.4);
    for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
        device.process(&mut [l, r], &[]);
    }
    (left, right)
}

#[test]
fn effects_suite_renders_are_bit_identical_across_block_sizes() {
    for kind in KINDS {
        let whole = render_in_blocks(kind, 8192);
        for block in [1, 7, 64, 333, 4096] {
            assert_eq!(render_in_blocks(kind, block), whole, "{kind} block {block}");
        }
        assert!(whole.0.iter().any(|s| *s != 0.0), "{kind} is not silent");
    }
}

#[test]
fn effects_suite_dry_mix_is_bit_exact_for_the_mixing_effects() {
    let cases: [(&str, u32); 6] = [
        (chorus::KIND, chorus::PARAM_MIX),
        (flanger::KIND, flanger::PARAM_MIX),
        (phaser::KIND, phaser::PARAM_MIX),
        (saturation::KIND, saturation::PARAM_MIX),
        (bitcrusher::KIND, bitcrusher::PARAM_MIX),
        (delay::KIND, delay::PARAM_MIX),
    ];
    let left = noise(9600, 3, 0.8);
    let right = noise(9600, 4, 0.8);
    for (kind, mix) in cases {
        let mut device = make(kind, &[(mix, 0.0)]);
        let (l, r) = run(&mut *device, &left, &right);
        assert_eq!(l, left, "{kind}");
        assert_eq!(r, right, "{kind}");
    }
}

// ----- delay -----

#[test]
fn effects_delay_repeats_the_impulse_at_exactly_the_delay_time() {
    let mut device = make(
        delay::KIND,
        &[
            (delay::PARAM_TIME, 0.1),
            (delay::PARAM_FEEDBACK, 0.0),
            (delay::PARAM_MIX, 100.0),
        ],
    );
    let (l, r) = run(&mut *device, &impulse(9600, 1.0), &impulse(9600, -0.5));
    assert_eq!(l[4800], 1.0);
    assert_eq!(r[4800], -0.5);
    assert_eq!(l.iter().filter(|s| **s != 0.0).count(), 1);
    assert_eq!(r.iter().filter(|s| **s != 0.0).count(), 1);
}

#[test]
fn effects_delay_synced_time_follows_the_tempo_and_note_value() {
    // (note index, tempo, expected frames at 48 kHz)
    let notes = delay::NOTES;
    let index = |name: &str| notes.iter().position(|n| *n == name).unwrap() as f64;
    for (note, tempo, frames) in [
        ("1/8", 90.0, 16_000),
        ("1/8.", 120.0, 18_000),
        ("1/4T", 120.0, 16_000),
        ("1/4", 120.0, 24_000),
        ("1/16", 150.0, 4_800),
        ("1 bar", 120.0, 96_000),
        ("1/32", 120.0, 3_000),
    ] {
        let mut device = make(
            delay::KIND,
            &[
                (delay::PARAM_MODE, 1.0),
                (delay::PARAM_NOTE, index(note)),
                (delay::PARAM_FEEDBACK, 0.0),
                (delay::PARAM_MIX, 100.0),
            ],
        );
        device.set_transport(tempo, true);
        // The tempo change glides unless it lands before the first block.
        device.reset();
        let (l, _) = run(
            &mut *device,
            &impulse(frames + 100, 1.0),
            &vec![0.0; frames + 100],
        );
        assert_eq!(peak_at(&l), frames, "{note} at {tempo}");
        assert!((l[frames] - 1.0).abs() < 1.0e-6, "{note} at {tempo}");
    }
}

#[test]
fn effects_delay_defaults_to_120_bpm_until_the_transport_is_set() {
    let mut device = make(
        delay::KIND,
        &[
            (delay::PARAM_MODE, 1.0),
            (delay::PARAM_NOTE, 10.0), // 1/4
            (delay::PARAM_FEEDBACK, 0.0),
            (delay::PARAM_MIX, 100.0),
        ],
    );
    let (l, _) = run(&mut *device, &impulse(30_000, 1.0), &vec![0.0; 30_000]);
    assert_eq!(peak_at(&l), 24_000);
    // A nonsense tempo is ignored.
    device.set_transport(f64::NAN, true);
    device.set_transport(-5.0, true);
    device.reset();
    let (l, _) = run(&mut *device, &impulse(30_000, 1.0), &vec![0.0; 30_000]);
    assert_eq!(peak_at(&l), 24_000);
}

#[test]
fn effects_delay_feedback_decays_by_the_feedback_ratio_per_repeat() {
    let mut device = make(
        delay::KIND,
        &[
            (delay::PARAM_TIME, 0.01),
            (delay::PARAM_FEEDBACK, 50.0),
            (delay::PARAM_MIX, 100.0),
        ],
    );
    let (l, _) = run(&mut *device, &impulse(2400, 1.0), &vec![0.0; 2400]);
    for (n, amplitude) in [(1, 1.0), (2, 0.5), (3, 0.25), (4, 0.125)] {
        assert!(
            (l[480 * n] - amplitude).abs() < 1.0e-6,
            "repeat {n}: {}",
            l[480 * n]
        );
    }
}

#[test]
fn effects_delay_ping_pong_alternates_channels() {
    let mut device = make(
        delay::KIND,
        &[
            (delay::PARAM_TIME, 0.01),
            (delay::PARAM_FEEDBACK, 50.0),
            (delay::PARAM_PING_PONG, 1.0),
            (delay::PARAM_MIX, 100.0),
        ],
    );
    let (l, r) = run(&mut *device, &impulse(2400, 1.0), &impulse(2400, 1.0));
    assert!((l[480] - 1.0).abs() < 1.0e-6 && r[480] == 0.0);
    assert!((r[960] - 0.5).abs() < 1.0e-6 && l[960] == 0.0);
    assert!((l[1440] - 0.25).abs() < 1.0e-6 && r[1440] == 0.0);
    assert!((r[1920] - 0.125).abs() < 1.0e-6 && l[1920] == 0.0);
}

#[test]
fn effects_delay_cut_filters_shape_only_the_repeats_after_the_first() {
    let settings = |extra: &[(u32, f64)]| {
        let mut all = vec![
            (delay::PARAM_TIME, 0.01),
            (delay::PARAM_FEEDBACK, 50.0),
            (delay::PARAM_MIX, 100.0),
        ];
        all.extend_from_slice(extra);
        all
    };
    let zeros = vec![0.0; 1500];
    let mut bright = make(delay::KIND, &settings(&[]));
    let (reference, _) = run(&mut *bright, &impulse(1500, 1.0), &zeros);
    let mut dark = make(delay::KIND, &settings(&[(delay::PARAM_HIGH_CUT, 1_000.0)]));
    let (dull, _) = run(&mut *dark, &impulse(1500, 1.0), &zeros);
    assert_eq!(dull[480], 1.0);
    assert!(
        dull[960].abs() < 0.15 * reference[960].abs(),
        "{}",
        dull[960]
    );
    let mut thin = make(delay::KIND, &settings(&[(delay::PARAM_LOW_CUT, 2_000.0)]));
    let (thin_out, _) = run(&mut *thin, &impulse(1500, 1.0), &zeros);
    assert_eq!(thin_out[480], 1.0);
    assert!(thin_out[960].abs() < 0.9 * reference[960].abs());
    assert!(thin_out[961] < 0.0, "a high-passed impulse undershoots");
}

#[test]
fn effects_delay_time_change_glides_without_clicks() {
    let mut device = make(
        delay::KIND,
        &[
            (delay::PARAM_TIME, 0.05),
            (delay::PARAM_FEEDBACK, 0.0),
            (delay::PARAM_MIX, 100.0),
        ],
    );
    let input = sine(440.0, 0.5, 24_000, RATE);
    let mut out = input.clone();
    let mut silent = input.clone();
    for (n, (a, b)) in out.chunks_mut(64).zip(silent.chunks_mut(64)).enumerate() {
        if n == 200 {
            device.set_param(delay::PARAM_TIME, 0.07);
        }
        device.process(&mut [a, b], &[]);
    }
    let biggest_step = out
        .windows(2)
        .skip(100)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0_f32, f32::max);
    // A 440 Hz sine of 0.5 moves at most 0.029 per frame; a click would be far larger.
    assert!(biggest_step < 0.05, "{biggest_step}");
}

// ----- utility -----

fn stereo_noise() -> (Vec<f32>, Vec<f32>) {
    (noise(2400, 21, 0.5), noise(2400, 22, 0.5))
}

#[test]
fn effects_utility_defaults_pass_audio_through_bit_exactly() {
    let (left, right) = stereo_noise();
    let mut device = make(utility::KIND, &[]);
    let (l, r) = run(&mut *device, &left, &right);
    assert_eq!((l, r), (left, right));
}

#[test]
fn effects_utility_gain_is_exact_in_decibels() {
    let (left, right) = stereo_noise();
    for gain_db in [6.0_f64, -12.0, 0.5, 24.0] {
        let mut device = make(utility::KIND, &[(utility::PARAM_GAIN, gain_db)]);
        let (l, r) = run(&mut *device, &left, &right);
        let factor = 10.0_f64.powf(gain_db / 20.0) as f32;
        for i in 0..left.len() {
            assert_eq!(l[i], left[i] * factor, "{gain_db} dB frame {i}");
            assert_eq!(r[i], right[i] * factor);
        }
    }
    let mut mute = make(utility::KIND, &[(utility::PARAM_GAIN, -80.0)]);
    let (l, r) = run(&mut *mute, &left, &right);
    assert!(l.iter().chain(&r).all(|s| *s == 0.0));
}

#[test]
fn effects_utility_width_zero_is_mono_and_two_hundred_doubles_the_side() {
    let (left, right) = stereo_noise();
    let mut mono = make(utility::KIND, &[(utility::PARAM_WIDTH, 0.0)]);
    let (l, r) = run(&mut *mono, &left, &right);
    assert_eq!(l, r);
    for i in 0..left.len() {
        assert!((l[i] - (left[i] + right[i]) * 0.5).abs() < 1.0e-7);
    }
    let mut wide = make(utility::KIND, &[(utility::PARAM_WIDTH, 200.0)]);
    let (l, r) = run(&mut *wide, &left, &right);
    for i in 0..left.len() {
        let side = (left[i] - right[i]) * 0.5;
        assert!(((l[i] - r[i]) * 0.5 - 2.0 * side).abs() < 1.0e-6);
        assert!(((l[i] + r[i]) * 0.5 - (left[i] + right[i]) * 0.5).abs() < 1.0e-6);
    }
}

#[test]
fn effects_utility_mono_invert_swap_and_balance() {
    let (left, right) = stereo_noise();
    let mut device = make(utility::KIND, &[(utility::PARAM_INVERT_LEFT, 1.0)]);
    let (l, r) = run(&mut *device, &left, &right);
    assert_eq!(l, left.iter().map(|s| -s).collect::<Vec<_>>());
    assert_eq!(r, right);

    let mut device = make(utility::KIND, &[(utility::PARAM_INVERT_RIGHT, 1.0)]);
    let (l, r) = run(&mut *device, &left, &right);
    assert_eq!(l, left);
    assert_eq!(r, right.iter().map(|s| -s).collect::<Vec<_>>());

    let mut device = make(utility::KIND, &[(utility::PARAM_SWAP, 1.0)]);
    let (l, r) = run(&mut *device, &left, &right);
    assert_eq!((l, r), (right.clone(), left.clone()));

    let mut device = make(utility::KIND, &[(utility::PARAM_MONO, 1.0)]);
    let (l, r) = run(&mut *device, &left, &right);
    assert_eq!(l, r);
    assert!((l[5] - (left[5] + right[5]) * 0.5).abs() < 1.0e-7);

    let mut device = make(utility::KIND, &[(utility::PARAM_BALANCE, 100.0)]);
    let (l, r) = run(&mut *device, &left, &right);
    assert!(l.iter().all(|s| *s == 0.0));
    assert_eq!(r, right);

    let mut device = make(utility::KIND, &[(utility::PARAM_BALANCE, -50.0)]);
    let (l, r) = run(&mut *device, &left, &right);
    assert_eq!(l, left);
    assert_eq!(r[9], right[9] * 0.5);
}

#[test]
fn effects_utility_dc_block_removes_offset() {
    let input: Vec<f32> = sine(220.0, 0.2, 48_000, RATE)
        .iter()
        .map(|s| s + 0.5)
        .collect();
    let mut device = make(utility::KIND, &[(utility::PARAM_DC_BLOCK, 1.0)]);
    let (l, _) = run(&mut *device, &input, &input);
    let tail = &l[43_200..];
    let mean = tail.iter().map(|s| f64::from(*s)).sum::<f64>() / tail.len() as f64;
    assert!(mean.abs() < 2.0e-3, "{mean}");
    assert!(rms(tail) > 0.1, "the tone survives");
}

// ----- gate -----

fn burst_then_quiet(loud_frames: usize, quiet_frames: usize) -> Vec<f32> {
    let mut signal = sine(300.0, 0.5, loud_frames, RATE);
    signal.extend(sine(300.0, 0.001, quiet_frames, RATE));
    signal
}

#[test]
fn effects_gate_closes_below_the_threshold_and_opens_above_it() {
    let settings = [(gate::PARAM_THRESHOLD, -40.0), (gate::PARAM_RANGE, 60.0)];
    let quiet = sine(300.0, 0.001, 48_000, RATE); // -60 dB
    let mut closed = make(gate::KIND, &settings);
    let (out, _) = run(&mut *closed, &quiet, &quiet);
    let tail = 24_000..;
    assert!(rms(&out[tail.clone()]) < 0.02 * rms(&quiet[tail]), "closed");

    let loud = sine(300.0, 0.1, 48_000, RATE); // -20 dB
    let mut open = make(gate::KIND, &settings);
    let (out, _) = run(&mut *open, &loud, &loud);
    let tail = 24_000..;
    let ratio = rms(&out[tail.clone()]) / rms(&loud[tail]);
    assert!((ratio - 1.0).abs() < 0.01, "open {ratio}");
}

#[test]
fn effects_gate_hold_keeps_it_open_after_the_signal_drops() {
    let input = burst_then_quiet(4_800, 48_000);
    let after = |hold: f64, from: usize, to: usize| {
        let mut device = make(
            gate::KIND,
            &[
                (gate::PARAM_THRESHOLD, -40.0),
                (gate::PARAM_RANGE, 60.0),
                (gate::PARAM_HOLD, hold),
                (gate::PARAM_RELEASE, 0.005),
            ],
        );
        let (out, _) = run(&mut *device, &input, &input);
        rms(&out[from..to]) / rms(&input[from..to])
    };
    // 0.1 s after the burst: a gate with 0.3 s of hold still passes, one without has closed.
    let window = (4_800 + 4_800, 4_800 + 7_200);
    assert!(after(0.3, window.0, window.1) > 0.9);
    assert!(after(0.0, window.0, window.1) < 0.1);
    // Long after the burst the held gate has closed too.
    assert!(after(0.3, 40_000, 52_000) < 0.05);
}

#[test]
fn effects_gate_lookahead_opens_before_the_transient_and_reports_latency() {
    let mut input = vec![0.0; 9_600];
    input[4_800..4_810].fill(0.5);
    let mut ahead = make(gate::KIND, &[(gate::PARAM_LOOKAHEAD, 3.0)]);
    assert_eq!(ahead.latency_frames(), 240);
    let (out, _) = run(&mut *ahead, &input, &input);
    assert!(out[4_800 + 240 + 5] > 0.45, "{}", out[4_800 + 240 + 5]);
    assert!(out[4_800..4_800 + 200].iter().all(|s| *s == 0.0));

    let mut plain = make(gate::KIND, &[]);
    assert_eq!(plain.latency_frames(), 0);
    let (out, _) = run(&mut *plain, &input, &input);
    assert!(out[4_800] < 0.05, "{}", out[4_800]);
}

#[test]
fn effects_gate_ratio_one_never_attenuates() {
    let quiet = sine(300.0, 0.001, 24_000, RATE);
    let mut device = make(gate::KIND, &[(gate::PARAM_RATIO, 1.0)]);
    let (out, _) = run(&mut *device, &quiet, &quiet);
    assert!((rms(&out[12_000..]) / rms(&quiet[12_000..]) - 1.0).abs() < 1.0e-3);
}

// ----- chorus, flanger, phaser -----

fn tone_and_noise() -> Vec<f32> {
    sine(1_000.0, 0.3, 48_000, RATE)
        .iter()
        .zip(noise(48_000, 5, 0.1))
        .map(|(a, b)| a + b)
        .collect()
}

#[test]
fn effects_modulation_wet_signal_differs_and_spread_decorrelates_channels() {
    let input = tone_and_noise();
    for kind in [chorus::KIND, flanger::KIND, phaser::KIND] {
        let mut device = make(kind, &[]);
        let (l, r) = run(&mut *device, &input, &input);
        assert_ne!(l, input, "{kind}");
        assert_ne!(l, r, "{kind}: default spread makes the channels differ");
        assert!(rms(&l) > 0.05 && rms(&l) < 2.0, "{kind}");
    }
    // Spread 0: identical LFO phase, so a mono input stays mono.
    for (kind, spread) in [
        (chorus::KIND, chorus::PARAM_SPREAD),
        (flanger::KIND, flanger::PARAM_SPREAD),
        (phaser::KIND, phaser::PARAM_SPREAD),
    ] {
        let mut device = make(kind, &[(spread, 0.0)]);
        let (l, r) = run(&mut *device, &input, &input);
        assert_eq!(l, r, "{kind}");
    }
}

#[test]
fn effects_chorus_with_no_depth_is_a_plain_delay() {
    let mut device = make(
        chorus::KIND,
        &[
            (chorus::PARAM_DEPTH, 0.0),
            (chorus::PARAM_DELAY, 0.02),
            (chorus::PARAM_MIX, 100.0),
        ],
    );
    let (l, _) = run(&mut *device, &impulse(2_000, 1.0), &impulse(2_000, 1.0));
    assert_eq!(peak_at(&l), 960);
    assert!((l[960] - 1.0).abs() < 1.0e-6);
}

#[test]
fn effects_flanger_negative_feedback_flips_the_repeat_and_stays_stable() {
    let mut device = make(
        flanger::KIND,
        &[
            (flanger::PARAM_DEPTH, 0.0),
            (flanger::PARAM_DELAY, 0.002),
            (flanger::PARAM_FEEDBACK, -50.0),
            (flanger::PARAM_MIX, 100.0),
        ],
    );
    let (l, _) = run(&mut *device, &impulse(1_000, 1.0), &impulse(1_000, 1.0));
    assert!((l[96] - 1.0).abs() < 1.0e-6);
    assert!((l[192] + 0.5).abs() < 1.0e-6);
    assert!((l[288] - 0.25).abs() < 1.0e-6);

    let mut hot = make(
        flanger::KIND,
        &[(flanger::PARAM_FEEDBACK, 95.0), (flanger::PARAM_MIX, 100.0)],
    );
    let loud = noise(96_000, 9, 1.0);
    let (l, r) = run(&mut *hot, &loud, &loud);
    let peak = l.iter().chain(&r).fold(0.0_f32, |m, s| m.max(s.abs()));
    assert!(peak < 20.5, "{peak}");
}

#[test]
fn effects_phaser_has_one_notch_per_pair_of_stages() {
    // The all-pass chain turns 180 degrees per stage by Nyquist; mixed 50/50 with the input,
    // every odd multiple of 180 degrees is a notch, so N stages make N / 2 of them. With the
    // sweep off the response is static: sweep sines and count the dips.
    let dips = |stage_index: f64| {
        let mut levels = Vec::new();
        let mut freq = 40.0_f64;
        while freq < 22_000.0 {
            let mut device = make(
                phaser::KIND,
                &[
                    (phaser::PARAM_DEPTH, 0.0),
                    (phaser::PARAM_FEEDBACK, 0.0),
                    (phaser::PARAM_SPREAD, 0.0),
                    (phaser::PARAM_STAGES, stage_index),
                ],
            );
            let input = sine(freq, 0.1, 9_600, RATE);
            let (out, _) = run(&mut *device, &input, &input);
            levels.push(db(rms(&out[4_800..]) / rms(&input[4_800..])));
            freq *= 1.01;
        }
        levels
            .windows(3)
            .filter(|w| w[1] < w[0] && w[1] < w[2] && w[1] < -10.0)
            .count()
    };
    for (index, stages) in [(0.0, 2), (1.0, 4), (3.0, 8), (4.0, 12)] {
        assert_eq!(dips(index), stages / 2, "{stages} stages");
    }
}

// ----- saturation -----

#[test]
fn effects_saturation_tanh_makes_odd_harmonics_and_tube_makes_even_ones() {
    let input = sine(1_000.0, 0.5, 4_800, RATE);
    let soft_settings = [
        (saturation::PARAM_DRIVE, 20.0),
        (saturation::PARAM_CURVE, 0.0),
    ];
    let mut soft = make(saturation::KIND, &soft_settings);
    let (out, _) = run(&mut *soft, &input, &input);
    let fundamental = harmonic(&out, 1);
    let (second, third, fifth) = (harmonic(&out, 2), harmonic(&out, 3), harmonic(&out, 5));
    assert!(
        db(second / fundamental) < -90.0,
        "even {}",
        db(second / fundamental)
    );
    assert!(
        db(third / fundamental) > -30.0,
        "odd {}",
        db(third / fundamental)
    );
    assert!(fifth > second * 1_000.0);

    let mut tube = make(
        saturation::KIND,
        &[
            (saturation::PARAM_DRIVE, 12.0),
            (saturation::PARAM_CURVE, 2.0),
        ],
    );
    let (out, _) = run(&mut *tube, &input, &input);
    let ratio = db(harmonic(&out, 2) / harmonic(&out, 1));
    assert!(ratio > -40.0, "tube 2nd harmonic {ratio} dB");
    // The DC blocker settles the offset.
    let tail = &out[2_400..];
    let mean = tail.iter().map(|s| f64::from(*s)).sum::<f64>() / tail.len() as f64;
    assert!(mean.abs() < 0.02, "{mean}");
}

#[test]
fn effects_saturation_curves_are_bounded_and_have_the_expected_shape() {
    let loud = sine(137.0, 2.0, 9_600, RATE);
    for (curve, bound) in [(0.0, 1.0), (1.0, 1.0), (2.0, 1.5), (3.0, 1.0)] {
        let mut device = make(
            saturation::KIND,
            &[
                (saturation::PARAM_DRIVE, 40.0),
                (saturation::PARAM_CURVE, curve),
            ],
        );
        let (out, _) = run(&mut *device, &loud, &loud);
        let peak = out.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
        assert!(f64::from(peak) <= bound + 1.0e-4, "curve {curve}: {peak}");
        assert!(peak > 0.5, "curve {curve} drives to its limit");
    }
    // Unity drive and output show the bare curves.
    let probe = [0.25_f32, 1.0, 1.5, 2.0, 3.0, -1.5];
    let mut hard = make(
        saturation::KIND,
        &[
            (saturation::PARAM_DRIVE, 0.0),
            (saturation::PARAM_CURVE, 1.0),
        ],
    );
    let (out, _) = run(&mut *hard, &probe, &probe);
    assert_eq!(out, [0.25, 1.0, 1.0, 1.0, 1.0, -1.0]);
    let mut fold = make(
        saturation::KIND,
        &[
            (saturation::PARAM_DRIVE, 0.0),
            (saturation::PARAM_CURVE, 3.0),
        ],
    );
    let (out, _) = run(&mut *fold, &probe, &probe);
    for (got, want) in out.iter().zip([0.25, 1.0, 0.5, 0.0, -1.0, -0.5]) {
        assert!((got - want).abs() < 1.0e-6, "{got} vs {want}");
    }
}

#[test]
fn effects_saturation_output_gain_scales_the_wet_signal() {
    let input = sine(300.0, 0.4, 2_400, RATE);
    let mut plain = make(saturation::KIND, &[]);
    let mut louder = make(saturation::KIND, &[(saturation::PARAM_OUTPUT, 6.0)]);
    let (a, _) = run(&mut *plain, &input, &input);
    let (b, _) = run(&mut *louder, &input, &input);
    let factor = 10.0_f64.powf(6.0 / 20.0);
    assert!((rms(&b) / rms(&a) - factor).abs() < 1.0e-4);
}

// ----- filter -----

#[test]
fn effects_filter_lowpass_and_highpass_are_three_db_down_at_the_cutoff() {
    for rate in [44_100.0, 48_000.0, 96_000.0] {
        for cutoff in [200.0, 1_000.0, 5_000.0] {
            for (mode, name) in [(0.0, "low"), (1.0, "high")] {
                let mut device = make_at(
                    filter::KIND,
                    &[(filter::PARAM_MODE, mode), (filter::PARAM_CUTOFF, cutoff)],
                    rate,
                );
                let measured = gain_db(&mut *device, cutoff, rate);
                assert!(
                    (measured + 3.01).abs() < 0.15,
                    "{name}pass {cutoff} Hz at {rate}: {measured}"
                );
            }
        }
    }
}

#[test]
fn effects_filter_slopes_pass_and_stop_the_right_bands() {
    let mut low = make(filter::KIND, &[(filter::PARAM_CUTOFF, 1_000.0)]);
    assert!(gain_db(&mut *low, 100.0, RATE).abs() < 0.2);
    low.reset();
    // Two poles: 12 dB per octave, 40 dB a decade up.
    assert!(gain_db(&mut *low, 10_000.0, RATE) < -35.0);

    let mut high = make(
        filter::KIND,
        &[(filter::PARAM_MODE, 1.0), (filter::PARAM_CUTOFF, 1_000.0)],
    );
    assert!(gain_db(&mut *high, 10_000.0, RATE).abs() < 0.2);
    high.reset();
    assert!(gain_db(&mut *high, 100.0, RATE) < -35.0);
}

#[test]
fn effects_filter_notch_rejects_the_cutoff_and_band_pass_peaks_at_unity() {
    let mut notch = make(
        filter::KIND,
        &[(filter::PARAM_MODE, 3.0), (filter::PARAM_CUTOFF, 1_000.0)],
    );
    assert!(gain_db(&mut *notch, 1_000.0, RATE) < -40.0);
    notch.reset();
    assert!(gain_db(&mut *notch, 100.0, RATE) > -0.5);
    notch.reset();
    assert!(gain_db(&mut *notch, 10_000.0, RATE) > -0.5);

    let mut band = make(
        filter::KIND,
        &[
            (filter::PARAM_MODE, 2.0),
            (filter::PARAM_CUTOFF, 2_000.0),
            (filter::PARAM_RESONANCE, 2.0),
        ],
    );
    assert!(gain_db(&mut *band, 2_000.0, RATE).abs() < 0.1);
    band.reset();
    assert!(gain_db(&mut *band, 200.0, RATE) < -15.0);
}

#[test]
fn effects_filter_resonance_peaks_by_q() {
    let mut device = make(
        filter::KIND,
        &[
            (filter::PARAM_CUTOFF, 1_000.0),
            (filter::PARAM_RESONANCE, 10.0),
        ],
    );
    let peak = gain_db(&mut *device, 1_000.0, RATE);
    assert!((peak - 20.0).abs() < 1.0, "{peak}");
}

#[test]
fn effects_filter_drive_saturates_and_lfo_sweeps_the_cutoff() {
    let small = sine(100.0, 0.05, 4_800, RATE);
    let big: Vec<f32> = small.iter().map(|s| s * 16.0).collect();
    let mut linear = make(filter::KIND, &[(filter::PARAM_CUTOFF, 5_000.0)]);
    let (a, _) = run(&mut *linear, &small, &small);
    linear.reset();
    let (b, _) = run(&mut *linear, &big, &big);
    for i in 0..4_800 {
        assert!((b[i] - a[i] * 16.0).abs() < 1.0e-5, "linear at drive 0");
    }
    let mut driven = make(
        filter::KIND,
        &[(filter::PARAM_CUTOFF, 5_000.0), (filter::PARAM_DRIVE, 24.0)],
    );
    let (c, _) = run(&mut *driven, &big, &big);
    let peak = c.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    assert!(peak < 0.2, "tanh(g x) / g limits to about 1/g: {peak}");

    let input = noise(48_000, 8, 0.5);
    let mut still = make(filter::KIND, &[(filter::PARAM_CUTOFF, 1_000.0)]);
    let mut swept = make(
        filter::KIND,
        &[
            (filter::PARAM_CUTOFF, 1_000.0),
            (filter::PARAM_LFO_DEPTH, 100.0),
            (filter::PARAM_LFO_RATE, 2.0),
        ],
    );
    let (a, _) = run(&mut *still, &input, &input);
    let (b, _) = run(&mut *swept, &input, &input);
    assert_ne!(a, b);
    // The sweep changes the loudness over time; a static cutoff does not.
    let spread = |signal: &[f32]| {
        let levels: Vec<f64> = signal.chunks(2_400).map(rms).collect();
        let max = levels.iter().cloned().fold(0.0, f64::max);
        let min = levels.iter().cloned().fold(f64::MAX, f64::min);
        max / min
    };
    assert!(spread(&b) > 2.0 * spread(&a));
}

// ----- bitcrusher -----

#[test]
fn effects_bitcrusher_quantizes_to_the_bit_depth() {
    let input = sine(97.0, 1.0, 9_600, RATE);
    for bits in [1.0, 2.0, 4.0, 8.0] {
        let mut device = make(
            bitcrusher::KIND,
            &[
                (bitcrusher::PARAM_BITS, bits),
                (bitcrusher::PARAM_DOWNSAMPLE, 1.0),
            ],
        );
        let (out, _) = run(&mut *device, &input, &input);
        let step = (1.0 - bits).exp2();
        let mut levels: Vec<i64> = Vec::new();
        for s in &out {
            let index = f64::from(*s) / step;
            assert!((index - index.round()).abs() < 1.0e-5, "{bits} bits: {s}");
            levels.push(index.round() as i64);
        }
        levels.sort_unstable();
        levels.dedup();
        assert!(
            levels.len() as f64 <= (bits.exp2()) + 1.0,
            "{bits} bits: {}",
            levels.len()
        );
        assert!(levels.len() > 1);
    }
    let mut one_bit = make(bitcrusher::KIND, &[(bitcrusher::PARAM_BITS, 1.0)]);
    let (out, _) = run(&mut *one_bit, &input, &input);
    assert!(out.iter().all(|s| [-1.0, 0.0, 1.0].contains(s)));
}

#[test]
fn effects_bitcrusher_holds_samples_and_is_transparent_at_full_resolution() {
    let input = noise(4_000, 31, 0.9);
    let mut device = make(
        bitcrusher::KIND,
        &[
            (bitcrusher::PARAM_BITS, 24.0),
            (bitcrusher::PARAM_DOWNSAMPLE, 4.0),
        ],
    );
    let (out, _) = run(&mut *device, &input, &input);
    for (i, s) in out.iter().enumerate() {
        assert_eq!(*s, input[i - i % 4], "frame {i}");
    }
    let mut clean = make(
        bitcrusher::KIND,
        &[
            (bitcrusher::PARAM_BITS, 24.0),
            (bitcrusher::PARAM_DOWNSAMPLE, 1.0),
        ],
    );
    let (out, _) = run(&mut *clean, &input, &input);
    assert_eq!(out, input);

    let mut fractional = make(
        bitcrusher::KIND,
        &[
            (bitcrusher::PARAM_BITS, 24.0),
            (bitcrusher::PARAM_DOWNSAMPLE, 2.5),
        ],
    );
    let (out, _) = run(&mut *fractional, &input, &input);
    let changes = out.windows(2).filter(|w| w[0] != w[1]).count();
    assert!((1_550..=1_650).contains(&changes), "{changes}");
}

// ----- review round: threshold, lookahead switching, bad input, other sample rates -----

#[test]
fn effects_gate_expands_from_the_threshold_not_the_closing_level() {
    // Hysteresis 3 dB, threshold -40 dB: a tone at -41.5 dB sits inside the hysteresis band
    // (it never opens the gate) and must be attenuated by (ratio - 1) * 1.5 dB = 13.5 dB or
    // more, not passed through; a tone at -38.5 dB is above the threshold and passes.
    let level = |db_level: f64| {
        let amplitude = 10.0_f64.powf(db_level / 20.0);
        // The detector follows the peak, so the tone's amplitude is the level.
        let input = sine(300.0, amplitude, 48_000, RATE);
        let mut device = make(
            gate::KIND,
            &[
                (gate::PARAM_THRESHOLD, -40.0),
                (gate::PARAM_HYSTERESIS, 3.0),
                (gate::PARAM_RATIO, 10.0),
                (gate::PARAM_RANGE, 60.0),
            ],
        );
        let (out, _) = run(&mut *device, &input, &input);
        db(rms(&out[24_000..]) / rms(&input[24_000..]))
    };
    let below = level(-41.5);
    assert!(below < -10.0, "-41.5 dB tone: {below} dB");
    let above = level(-38.5);
    assert!(above > -0.5, "-38.5 dB tone: {above} dB");
}

#[test]
fn effects_gate_lookahead_switched_on_later_never_replays_stale_audio() {
    let mut device = make(gate::KIND, &[(gate::PARAM_THRESHOLD, -80.0)]);
    let loud = noise(4_800, 41, 0.5);
    run(&mut *device, &loud, &loud);
    device.set_param(gate::PARAM_LOOKAHEAD, 4.0); // 10 ms = 480 frames
    assert_eq!(device.latency_frames(), 480);
    let silence = vec![0.0; 960];
    let (l, _) = run(&mut *device, &silence, &silence);
    // The delayed signal is the last 480 frames of the loud block (what was just heard), then
    // silence: never audio from before that.
    assert!(l[..480].iter().any(|s| *s != 0.0));
    assert!(l[480..].iter().all(|s| *s == 0.0));
}

#[test]
fn effects_suite_a_non_finite_input_cannot_poison_the_state() {
    for kind in KINDS {
        let mut device = make(kind, &[]);
        let mut left = vec![0.0; 288_000];
        let mut right = vec![0.0; 288_000];
        left[..64].copy_from_slice(&noise(64, 1, 0.5));
        right[..64].copy_from_slice(&noise(64, 2, 0.5));
        left[10] = f32::NAN;
        right[11] = f32::INFINITY;
        left[12] = f32::NEG_INFINITY;
        right[13] = f32::NAN;
        device.process(&mut [&mut left, &mut right], &[]);
        assert!(
            left.iter().chain(&right).all(|s| s.is_finite()),
            "{kind} stays finite"
        );
        let tail = &left[left.len() - 24_000..];
        assert!(
            tail.iter().all(|s| s.abs() < 1.0e-3),
            "{kind} decays to silence"
        );
    }
}

#[test]
fn effects_suite_core_behaviour_holds_at_44100_and_96000() {
    for rate in [44_100.0_f32, 96_000.0] {
        let per_ms = f64::from(rate) / 1000.0;
        // Delay: free and synced repeats land on the exact frame.
        let frames = (100.0 * per_ms) as usize;
        let mut free = make_at(
            delay::KIND,
            &[
                (delay::PARAM_TIME, 0.1),
                (delay::PARAM_FEEDBACK, 0.0),
                (delay::PARAM_MIX, 100.0),
            ],
            rate,
        );
        let (l, _) = run(
            &mut *free,
            &impulse(frames * 2, 1.0),
            &vec![0.0; frames * 2],
        );
        assert_eq!(l[frames], 1.0, "delay at {rate}");
        let mut synced = make_at(
            delay::KIND,
            &[
                (delay::PARAM_MODE, 1.0),
                (delay::PARAM_NOTE, 7.0),
                (delay::PARAM_FEEDBACK, 0.0),
                (delay::PARAM_MIX, 100.0),
            ],
            rate,
        );
        synced.set_transport(90.0, true);
        synced.reset();
        let eighth = (f64::from(rate) / 3.0).round() as usize; // 1/8 at 90 BPM = 1/3 s
        let (l, _) = run(
            &mut *synced,
            &impulse(eighth + 10, 1.0),
            &vec![0.0; eighth + 10],
        );
        assert_eq!(peak_at(&l), eighth, "synced at {rate}");

        // Gate: closes on a quiet tone, passes a loud one, reports lookahead frames.
        let quiet = sine(300.0, 0.001, rate as usize, rate);
        let mut closed = make_at(gate::KIND, &[], rate);
        let (out, _) = run(&mut *closed, &quiet, &quiet);
        let half = quiet.len() / 2;
        assert!(
            rms(&out[half..]) < 0.02 * rms(&quiet[half..]),
            "gate at {rate}"
        );
        let loud = sine(300.0, 0.1, rate as usize, rate);
        let mut open = make_at(gate::KIND, &[], rate);
        let (out, _) = run(&mut *open, &loud, &loud);
        assert!((rms(&out[half..]) / rms(&loud[half..]) - 1.0).abs() < 0.01);
        let ahead = make_at(gate::KIND, &[(gate::PARAM_LOOKAHEAD, 3.0)], rate);
        assert_eq!(ahead.latency_frames(), (5.0 * per_ms).round() as u32);

        // Modulation: the wet signal differs, a dry mix is exact, output stays sane.
        let input = sine(1_000.0, 0.3, rate as usize, rate);
        for (kind, mix) in [
            (chorus::KIND, chorus::PARAM_MIX),
            (flanger::KIND, flanger::PARAM_MIX),
            (phaser::KIND, phaser::PARAM_MIX),
        ] {
            let mut wet = make_at(kind, &[], rate);
            let (l, _) = run(&mut *wet, &input, &input);
            assert_ne!(l, input, "{kind} at {rate}");
            assert!(l.iter().all(|s| s.abs() < 2.0));
            let mut dry = make_at(kind, &[(mix, 0.0)], rate);
            let (l, _) = run(&mut *dry, &input, &input);
            assert_eq!(l, input, "{kind} dry at {rate}");
        }

        // Filter: -3 dB at the cutoff.
        let mut low = make_at(filter::KIND, &[(filter::PARAM_CUTOFF, 2_000.0)], rate);
        assert!(
            (gain_db(&mut *low, 2_000.0, rate) + 3.01).abs() < 0.15,
            "filter at {rate}"
        );

        // Bitcrusher: grid and hold are in frames, not time.
        let mut crush = make_at(
            bitcrusher::KIND,
            &[
                (bitcrusher::PARAM_BITS, 4.0),
                (bitcrusher::PARAM_DOWNSAMPLE, 4.0),
            ],
            rate,
        );
        let (out, _) = run(&mut *crush, &input, &input);
        for (i, s) in out.iter().enumerate() {
            assert!(
                (f64::from(*s) / 0.125).fract().abs() < 1.0e-5,
                "grid at {rate}"
            );
            assert_eq!(*s, out[i - i % 4], "hold at {rate}");
        }
    }
}

#[test]
fn effects_suite_dry_mix_turns_a_non_finite_sample_into_silence_and_keeps_the_rest_exact() {
    let cases: [(&str, u32); 6] = [
        (chorus::KIND, chorus::PARAM_MIX),
        (flanger::KIND, flanger::PARAM_MIX),
        (phaser::KIND, phaser::PARAM_MIX),
        (saturation::KIND, saturation::PARAM_MIX),
        (bitcrusher::KIND, bitcrusher::PARAM_MIX),
        (delay::KIND, delay::PARAM_MIX),
    ];
    let clean = noise(2_400, 51, 0.8);
    for (kind, mix) in cases {
        let mut input = clean.clone();
        input[100] = f32::NAN;
        input[200] = f32::INFINITY;
        let mut device = make(kind, &[(mix, 0.0)]);
        let (l, _) = run(&mut *device, &input, &input);
        assert_eq!((l[100], l[200]), (0.0, 0.0), "{kind}");
        for (i, s) in l.iter().enumerate() {
            if i != 100 && i != 200 {
                assert_eq!(*s, clean[i], "{kind} frame {i}");
            }
        }
    }
}
