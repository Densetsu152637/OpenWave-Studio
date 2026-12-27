//! The built-in sampler: zone mapping, velocity layers, round robin, loops, one-shots,
//! envelopes, pitch and sample-rate conversion, choke groups, the sustain pedal, voice
//! stealing, program swaps, determinism and realtime safety. Run with
//! `cargo test -p ow-dsp sampler`.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use ow_dsp::instruments::sampler::{
    self, LoadedProgram, LoopMode, OffMode, Program, ProgramError, SampleData, Sampler, Zone,
};
use ow_dsp::{Device, Event, find};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const RATE: f32 = 48_000.0;

fn render(dev: &mut dyn Device, events: &[Event], frames: usize) -> (Vec<f32>, Vec<f32>) {
    let mut left = vec![0.5; frames];
    let mut right = vec![0.5; frames];
    dev.process(&mut [&mut left, &mut right], events);
    (left, right)
}

/// A constant (DC) mono sample: with full sustain and no velocity tracking, a voice playing it
/// outputs exactly `value` at any pitch, which identifies the zone that played.
fn dc(value: f32, frames: usize) -> Arc<SampleData> {
    Arc::new(SampleData::mono(vec![value; frames], RATE).unwrap())
}

fn sine(hz: f64, rate: f32, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|n| (std::f64::consts::TAU * hz * n as f64 / f64::from(rate)).sin() as f32)
        .collect()
}

/// A zone over `keys` and `vels` playing `sample` at full level whatever the velocity.
fn zone(sample: usize, keys: (u8, u8), vels: (u8, u8)) -> Zone {
    Zone {
        sample,
        lokey: keys.0,
        hikey: keys.1,
        lovel: vels.0,
        hivel: vels.1,
        amp_veltrack: 0.0,
        ..Zone::default()
    }
}

fn program(samples: Vec<Arc<SampleData>>, zones: Vec<Zone>) -> Box<LoadedProgram> {
    LoadedProgram::boxed(Arc::new(Program::new(samples, zones).unwrap()))
}

/// A sampler at 48 kHz playing `samples` through `zones`.
fn sampler_with(samples: Vec<Arc<SampleData>>, zones: Vec<Zone>) -> Sampler {
    let mut dev = Sampler::new();
    dev.prepare(RATE, 4096);
    assert!(dev.swap_program(Some(program(samples, zones))).is_none());
    dev
}

/// The left output `at` frames after a note-on of `key` at `velocity` (frames from a reset).
fn level_after_note(dev: &mut Sampler, key: u8, velocity: u8, at: usize) -> f32 {
    dev.reset();
    let (left, _) = render(dev, &[Event::note_on(0, key, velocity)], at + 1);
    left[at]
}

/// Frequency of `signal` from its rising zero crossings (linearly interpolated).
fn frequency(signal: &[f32], rate: f32) -> f64 {
    let mut crossings = Vec::new();
    for n in 1..signal.len() {
        let (a, b) = (f64::from(signal[n - 1]), f64::from(signal[n]));
        if a < 0.0 && b >= 0.0 {
            crossings.push(n as f64 - 1.0 + a / (a - b));
        }
    }
    let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
    (crossings.len() - 1) as f64 * f64::from(rate) / (last - first)
}

fn max_step(signal: &[f32]) -> f32 {
    signal
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0e-6
}

#[test]
fn sampler_maps_keys_to_zones_at_their_boundaries() {
    let mut dev = sampler_with(
        vec![dc(0.1, 4800), dc(0.2, 4800)],
        vec![zone(0, (60, 64), (1, 127)), zone(1, (65, 70), (1, 127))],
    );
    let expected = [
        (59, 0.0),
        (60, 0.1),
        (64, 0.1),
        (65, 0.2),
        (70, 0.2),
        (71, 0.0),
    ];
    for (key, value) in expected {
        let got = level_after_note(&mut dev, key, 100, 500);
        assert!(near(got, value), "key {key}: {got}, expected {value}");
    }
}

#[test]
fn sampler_velocity_layers_pick_one_layer_per_velocity() {
    let samples = vec![dc(0.3, 4800), dc(0.4, 4800), dc(0.5, 4800)];
    let zones = vec![
        zone(0, (40, 40), (1, 63)),
        zone(1, (40, 40), (64, 100)),
        zone(2, (40, 40), (101, 127)),
    ];
    let program = Program::new(samples.clone(), zones.clone()).unwrap();
    assert_eq!(program.zones_at(40, 64).collect::<Vec<_>>(), [1]);
    assert_eq!(program.zones_at(41, 64).count(), 0);
    let mut dev = sampler_with(samples, zones);
    for (velocity, value) in [
        (1, 0.3),
        (63, 0.3),
        (64, 0.4),
        (100, 0.4),
        (101, 0.5),
        (127, 0.5),
    ] {
        let got = level_after_note(&mut dev, 40, velocity, 500);
        assert!(
            near(got, value),
            "velocity {velocity}: {got}, expected {value}"
        );
    }
}

#[test]
fn sampler_layers_every_zone_a_note_falls_into() {
    let mut dev = sampler_with(
        vec![dc(0.1, 4800), dc(0.25, 4800)],
        vec![zone(0, (0, 127), (1, 127)), zone(1, (60, 60), (1, 127))],
    );
    assert!(near(level_after_note(&mut dev, 60, 100, 500), 0.35));
    assert_eq!(dev.active_voices(), 2);
    assert!(near(level_after_note(&mut dev, 61, 100, 500), 0.1));
}

/// Plays `notes` note-ons of key 60 one after another (each released and faded out before the
/// next) and returns the level each one played at.
fn round_robin_sequence(dev: &mut Sampler, notes: usize) -> Vec<f32> {
    (0..notes)
        .map(|_| {
            let (left, _) = render(dev, &[Event::note_on(0, 60, 100)], 400);
            render(dev, &[Event::note_off(0, 60)], 2000);
            assert_eq!(dev.active_voices(), 0);
            left[300]
        })
        .collect()
}

#[test]
fn sampler_round_robin_order_is_deterministic() {
    let build = || {
        let mut dev = sampler_with(
            vec![dc(0.1, 9600), dc(0.2, 9600), dc(0.3, 9600)],
            (0..3)
                .map(|i| Zone {
                    seq_length: 3,
                    seq_position: i as u32 + 1,
                    ..zone(i, (0, 127), (1, 127))
                })
                .collect(),
        );
        dev.set_param(sampler::PARAM_RELEASE, 0.001);
        dev
    };
    let mut dev = build();
    let first = round_robin_sequence(&mut dev, 7);
    let expected = [0.1, 0.2, 0.3, 0.1, 0.2, 0.3, 0.1];
    for (got, want) in first.iter().zip(expected) {
        assert!(near(*got, want), "{first:?}");
    }
    // A reset (a new playback pass) starts the cycle over; another instance plays the same.
    dev.reset();
    assert_eq!(round_robin_sequence(&mut dev, 7), first);
    assert_eq!(round_robin_sequence(&mut build(), 7), first);
}

#[test]
fn sampler_loop_region_repeats_and_joins_without_a_click() {
    // 500 Hz: a period of 96 frames. The loop is ten whole periods.
    let data = sine(500.0, RATE, 2000);
    let looped = |loop_end: u64| Zone {
        keycenter: 60,
        loop_mode: Some(LoopMode::Continuous),
        loop_start: Some(480),
        loop_end: Some(loop_end),
        ..zone(0, (0, 127), (1, 127))
    };
    let sample = Arc::new(SampleData::mono(data.clone(), RATE).unwrap());
    let mut dev = sampler_with(vec![sample.clone()], vec![looped(1439)]);
    let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 100)], 20_000);
    // Long past the sample's end the loop still plays, frame for frame.
    for n in [2_000, 9_999, 19_999] {
        let source = 480 + (n - 480) % 960;
        assert!(near(left[n], data[source]), "frame {n}");
    }
    let expected_step = max_step(&data);
    assert!(max_step(&left[100..]) <= expected_step + 1.0e-5);

    // Played a fourth up (a fractional read step), the joins stay as smooth as the sine.
    dev.reset();
    let (left, _) = render(&mut dev, &[Event::note_on(0, 65, 100)], 20_000);
    let pitched_step = (std::f64::consts::TAU * 500.0 * (5.0_f64 / 12.0).exp2() / 48_000.0) as f32;
    let smooth = max_step(&left[100..]);
    assert!(smooth <= pitched_step * 1.02, "{smooth} vs {pitched_step}");

    // The check is sensitive: a loop cut mid-period clicks at every join.
    let mut bad = sampler_with(vec![sample], vec![looped(1439 - 40)]);
    let (left, _) = render(&mut bad, &[Event::note_on(0, 65, 100)], 20_000);
    assert!(max_step(&left[100..]) > pitched_step * 3.0);
}

#[test]
fn sampler_sustain_loop_plays_out_to_the_end_after_release() {
    let data = sine(500.0, RATE, 2000);
    let mut dev = sampler_with(
        vec![Arc::new(SampleData::mono(data, RATE).unwrap())],
        vec![Zone {
            loop_mode: Some(LoopMode::Sustain),
            loop_start: Some(480),
            loop_end: Some(1439),
            ..zone(0, (0, 127), (1, 127))
        }],
    );
    dev.set_param(sampler::PARAM_RELEASE, 10.0);
    let (held, _) = render(&mut dev, &[Event::note_on(0, 60, 100)], 5_000);
    assert!(
        held[4_000..].iter().any(|s| s.abs() > 0.5),
        "the loop holds"
    );
    let (released, _) = render(&mut dev, &[Event::note_off(0, 60)], 3_000);
    // Within the frames left after the loop (at most 2000 - 480) the voice reaches the end.
    assert!(released[..100].iter().any(|s| s.abs() > 0.3));
    assert!(released[1_520..].iter().all(|s| *s == 0.0));
    assert_eq!(dev.active_voices(), 0);
}

#[test]
fn sampler_one_shot_ignores_note_off_and_no_loop_releases() {
    let play = |mode| {
        let mut dev = sampler_with(
            vec![dc(0.5, 2_000)],
            vec![Zone {
                loop_mode: Some(mode),
                ..zone(0, (0, 127), (1, 127))
            }],
        );
        dev.set_param(sampler::PARAM_RELEASE, 0.01);
        let events = [Event::note_on(0, 60, 100), Event::note_off(100, 60)];
        let (left, _) = render(&mut dev, &events, 3_000);
        (left, dev.active_voices())
    };
    let (one_shot, voices) = play(LoopMode::OneShot);
    assert!(near(one_shot[1_500], 0.5) && near(one_shot[1_999], 0.5));
    assert!(
        one_shot[2_000..].iter().all(|s| *s == 0.0),
        "ends with the sample"
    );
    assert_eq!(voices, 0);
    let (no_loop, _) = play(LoopMode::NoLoop);
    assert!(near(no_loop[99], 0.5));
    assert!(
        no_loop[1_500].abs() < 1.0e-4,
        "released: {}",
        no_loop[1_500]
    );
}

#[test]
fn sampler_envelope_attack_and_release_follow_their_times() {
    let mut dev = sampler_with(vec![dc(1.0, 96_000)], vec![zone(0, (0, 127), (1, 127))]);
    dev.set_param(sampler::PARAM_ATTACK, 0.01);
    dev.set_param(sampler::PARAM_RELEASE, 0.1);
    let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 100)], 1_000);
    assert!((left[239] - 0.5).abs() < 0.01, "half way up: {}", left[239]);
    assert!(near(left[999], 1.0));
    let (left, _) = render(&mut dev, &[Event::note_off(0, 60)], 12_000);
    // 60 dB down after the release time.
    let at_release = left[4_800];
    assert!((at_release / 1.0e-3 - 1.0).abs() < 0.1, "{at_release}");
    assert!(left[11_000..].iter().all(|s| *s == 0.0));
    assert_eq!(dev.active_voices(), 0);
}

#[test]
fn sampler_zone_envelope_overrides_the_parameters() {
    let mut zone = zone(0, (0, 127), (1, 127));
    zone.envelope.sustain = Some(0.25);
    zone.envelope.decay = Some(0.01);
    let mut dev = sampler_with(vec![dc(1.0, 48_000)], vec![zone]);
    let level = level_after_note(&mut dev, 60, 100, 4_000);
    assert!((level - 0.25).abs() < 1.0e-4, "{level}");
}

#[test]
fn sampler_pitch_tracks_the_key_from_the_keycenter() {
    let sample = Arc::new(SampleData::mono(sine(440.0, RATE, 48_000), RATE).unwrap());
    let base = Zone {
        keycenter: 69,
        ..zone(0, (0, 127), (1, 127))
    };
    let measure = |zone: Zone, key: u8, tune: f64| {
        let mut dev = sampler_with(vec![sample.clone()], vec![zone]);
        dev.set_param(sampler::PARAM_TUNE, tune);
        let (left, _) = render(&mut dev, &[Event::note_on(0, key, 100)], 12_000);
        frequency(&left[1_000..], RATE)
    };
    let close = |got: f64, want: f64| (got / want - 1.0).abs() < 1.0e-3;
    assert!(close(measure(base, 69, 0.0), 440.0));
    let octave_up = measure(base, 81, 0.0);
    assert!(close(octave_up, 880.0), "{octave_up}");
    assert!(close(measure(base, 57, 0.0), 220.0));
    // Transpose, tune and the device's tuning move the pitch the same way.
    let transposed = Zone {
        transpose: 12,
        ..base
    };
    assert!(close(measure(transposed, 69, 0.0), 880.0));
    let tuned = Zone {
        tune: 1200.0,
        ..base
    };
    assert!(close(measure(tuned, 69, 0.0), 880.0));
    assert!(close(measure(base, 69, 12.0), 880.0));
    // Without key tracking every key plays the recorded pitch.
    let fixed = Zone {
        keytrack: 0.0,
        ..base
    };
    assert!(close(measure(fixed, 81, 0.0), 440.0));
}

#[test]
fn sampler_converts_the_sample_rate() {
    for source_rate in [24_000.0_f32, 44_100.0, 96_000.0] {
        let frames = source_rate as usize / 2;
        let data = SampleData::mono(sine(440.0, source_rate, frames), source_rate).unwrap();
        let mut dev = sampler_with(vec![Arc::new(data)], vec![zone(0, (0, 127), (1, 127))]);
        let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 100)], 30_000);
        let hz = frequency(&left[500..20_000], RATE);
        assert!((hz / 440.0 - 1.0).abs() < 1.0e-3, "{source_rate}: {hz}");
        // Half a second of source lasts half a second of output.
        assert!(left[23_000].abs() > 0.0 || left[23_001].abs() > 0.0);
        assert!(left[24_010..].iter().all(|s| *s == 0.0), "{source_rate}");
    }
}

#[test]
fn sampler_zone_volume_pan_and_stereo_samples() {
    let stereo = Arc::new(SampleData::new(vec![vec![0.2; 4800], vec![0.4; 4800]], RATE).unwrap());
    let cases = [
        (dc(0.5, 4800), -20.0 * 2.0_f64.log10(), 0.0, (0.25, 0.25)),
        (
            dc(0.5, 4800),
            0.0,
            100.0,
            (0.0, 0.5 * std::f32::consts::SQRT_2),
        ),
        (
            dc(0.5, 4800),
            0.0,
            -100.0,
            (0.5 * std::f32::consts::SQRT_2, 0.0),
        ),
        (stereo.clone(), 0.0, 0.0, (0.2, 0.4)),
        (stereo.clone(), 0.0, -100.0, (0.2, 0.0)),
        (stereo, 0.0, 50.0, (0.1, 0.4)),
    ];
    for (sample, volume, pan, (l, r)) in cases {
        let mut dev = sampler_with(
            vec![sample],
            vec![Zone {
                volume,
                pan,
                ..zone(0, (0, 127), (1, 127))
            }],
        );
        let (left, right) = render(&mut dev, &[Event::note_on(0, 60, 100)], 600);
        assert!(
            (left[500] - l).abs() < 1.0e-5 && (right[500] - r).abs() < 1.0e-5,
            "volume {volume} pan {pan}: ({}, {})",
            left[500],
            right[500]
        );
    }
}

#[test]
fn sampler_velocity_tracking_follows_the_square_law() {
    let mut dev = sampler_with(
        vec![dc(1.0, 4800)],
        vec![Zone {
            amp_veltrack: 100.0,
            ..zone(0, (0, 127), (1, 127))
        }],
    );
    let level = level_after_note(&mut dev, 60, 64, 500);
    assert!(
        (level - (64.0_f32 / 127.0).powi(2)).abs() < 1.0e-5,
        "{level}"
    );
    assert!(near(level_after_note(&mut dev, 60, 127, 500), 1.0));
}

#[test]
fn sampler_offset_and_end_bound_the_played_frames() {
    let ramp: Vec<f32> = (0..1000).map(|n| n as f32 / 1000.0).collect();
    let mut dev = sampler_with(
        vec![Arc::new(SampleData::mono(ramp, RATE).unwrap())],
        vec![Zone {
            offset: 200,
            end: Some(599),
            ..zone(0, (0, 127), (1, 127))
        }],
    );
    let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 100)], 1000);
    assert!(near(left[300], 0.5));
    assert!(left[400..].iter().all(|s| *s == 0.0));
}

#[test]
fn sampler_choke_groups_stop_older_voices() {
    // Closed hat (key 42) and open hat (key 46) share group 1; the open hat is off by it.
    let hats = |off_mode| {
        sampler_with(
            vec![dc(0.2, 48_000), dc(0.3, 48_000)],
            vec![
                Zone {
                    loop_mode: Some(LoopMode::OneShot),
                    group: 1,
                    ..zone(0, (42, 42), (1, 127))
                },
                Zone {
                    loop_mode: Some(LoopMode::OneShot),
                    group: 1,
                    off_by: 1,
                    off_mode,
                    ..zone(1, (46, 46), (1, 127))
                },
            ],
        )
    };
    let mut dev = hats(OffMode::Fast);
    let (left, _) = render(&mut dev, &[Event::note_on(0, 46, 100)], 1000);
    assert!(near(left[999], 0.3), "the open hat rings");
    let (left, _) = render(&mut dev, &[Event::note_on(0, 42, 100)], 3000);
    assert!(
        near(left[2_999], 0.2),
        "only the closed hat is left: {}",
        left[2_999]
    );
    assert!(
        max_step(&left) < 0.05,
        "the choke is a quick fade, not a cut"
    );
    assert_eq!(dev.active_voices(), 1);
    // A new open hat chokes the previous one, not itself.
    let mut dev = hats(OffMode::Fast);
    render(&mut dev, &[Event::note_on(0, 46, 100)], 1000);
    let (left, _) = render(&mut dev, &[Event::note_on(0, 46, 100)], 3000);
    assert!(near(left[2_999], 0.3));
    // `off_mode=normal` stops with the release instead (here the 0.2 s default).
    let mut dev = hats(OffMode::Normal);
    render(&mut dev, &[Event::note_on(0, 46, 100)], 1000);
    let (left, _) = render(&mut dev, &[Event::note_on(0, 42, 100)], 3000);
    assert!(left[999] > 0.3, "{}", left[999]);
}

#[test]
fn sampler_sustain_pedal_holds_released_notes() {
    let mut dev = sampler_with(vec![dc(0.5, 96_000)], vec![zone(0, (0, 127), (1, 127))]);
    dev.set_param(sampler::PARAM_RELEASE, 0.01);
    let events = [
        Event::control_change(0, 64, 127),
        Event::note_on(0, 60, 100),
        Event::note_off(100, 60),
    ];
    let (left, _) = render(&mut dev, &events, 5_000);
    assert!(near(left[4_999], 0.5), "held by the pedal");
    let (left, _) = render(&mut dev, &[Event::control_change(0, 64, 0)], 5_000);
    assert!(left[4_999] == 0.0);
    assert_eq!(dev.active_voices(), 0);
}

#[test]
fn sampler_steals_voices_without_clicks() {
    let mut dev = sampler_with(vec![dc(0.01, 96_000)], vec![zone(0, (0, 127), (1, 127))]);
    let mut out = Vec::new();
    for note in 0..40_u8 {
        let (left, _) = render(&mut dev, &[Event::note_on(0, 20 + note, 100)], 200);
        out.extend(left);
    }
    assert_eq!(dev.active_voices(), sampler::VOICES);
    assert!(out.iter().all(|s| s.is_finite() && *s <= 0.33));
    // 32 voices plus what is left of the last stolen voice's tail.
    assert!((out[out.len() - 1] - 0.32).abs() < 0.002);
    // The steps are the attacks of new notes (0.01 over 48 frames), not cut voices.
    assert!(max_step(&out) < 0.001, "{}", max_step(&out));
}

#[test]
fn sampler_without_a_program_is_silent() {
    let mut dev = Sampler::new();
    dev.prepare(RATE, 512);
    let (left, right) = render(&mut dev, &[Event::note_on(0, 60, 127)], 512);
    assert!(left.iter().chain(&right).all(|s| *s == 0.0));
    let mut dev = sampler_with(vec![dc(0.5, 4800)], vec![zone(0, (0, 127), (1, 127))]);
    let old = dev.swap_program(None);
    assert!(old.is_some());
    let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 127)], 512);
    assert!(left.iter().all(|s| *s == 0.0));
    // A device that plays no samples hands the program straight back.
    let mut synth = find("builtin.synth").unwrap().create(RATE, 512);
    assert!(synth.swap_program(old).is_some());
}

#[test]
fn sampler_program_swap_during_notes_is_declicked() {
    let tone = Arc::new(SampleData::mono(sine(100.0, RATE, 96_000), RATE).unwrap());
    let mut dev = sampler_with(vec![tone], vec![zone(0, (0, 127), (1, 127))]);
    // 100 Hz: 120 frames could hold a quarter period: render to near a peak.
    let (before, _) = render(&mut dev, &[Event::note_on(0, 60, 127)], 4_920);
    assert!(before[4_919].abs() > 0.9);
    let old = dev.swap_program(Some(program(
        vec![dc(0.25, 48_000)],
        vec![zone(0, (0, 127), (1, 127))],
    )));
    assert!(old.is_some());
    assert_eq!(dev.active_voices(), 0, "the old program's voices stop");
    let (after, _) = render(&mut dev, &[], 2_000);
    assert!(
        (after[0] - before[4_919]).abs() < 0.02,
        "continuous across the swap"
    );
    assert!(max_step(&after) < 0.02);
    assert!(after[1_999] == 0.0, "the tail dies away");
    // The new program plays.
    let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 127)], 600);
    assert!(near(left[500], 0.25));
}

/// A busy program and score: loops, one-shots, round robin, layers, stereo, pitch, a choke.
fn busy_sampler() -> Sampler {
    let tone = Arc::new(SampleData::mono(sine(330.0, 44_100.0, 30_000), 44_100.0).unwrap());
    let stereo = Arc::new(
        SampleData::new(
            vec![sine(200.0, RATE, 20_000), sine(300.0, RATE, 20_000)],
            RATE,
        )
        .unwrap(),
    );
    let mut dev = sampler_with(
        vec![tone, stereo, dc(0.1, 3_000), dc(0.2, 3_000)],
        vec![
            Zone {
                loop_mode: Some(LoopMode::Sustain),
                loop_start: Some(1_000),
                loop_end: Some(9_000),
                keycenter: 64,
                ..zone(0, (40, 80), (1, 100))
            },
            Zone {
                pan: 30.0,
                tune: 7.0,
                amp_veltrack: 100.0,
                ..zone(1, (40, 80), (101, 127))
            },
            Zone {
                loop_mode: Some(LoopMode::OneShot),
                seq_length: 2,
                seq_position: 1,
                group: 1,
                off_by: 1,
                ..zone(2, (36, 39), (1, 127))
            },
            Zone {
                loop_mode: Some(LoopMode::OneShot),
                seq_length: 2,
                seq_position: 2,
                // A complete envelope, as SFZ zones carry: its coefficients are fixed per note.
                envelope: ow_dsp::program::ZoneEnvelope {
                    attack: Some(0.002),
                    decay: Some(0.05),
                    sustain: Some(0.6),
                    release: Some(0.03),
                },
                ..zone(3, (36, 39), (1, 127))
            },
        ],
    );
    dev.set_param(sampler::PARAM_RELEASE, 0.05);
    dev.set_param(sampler::PARAM_TUNE, 0.5);
    dev
}

fn busy_score(frames: u32) -> Vec<Event> {
    let mut events = Vec::new();
    let mut t = 0;
    let mut i = 0_u32;
    while t < frames {
        let key = 36 + (i * 7 % 45) as u8;
        events.push(Event::note_on(t, key, 1 + (i * 37 % 127) as u8));
        if i.is_multiple_of(5) {
            events.push(Event::control_change(
                t + 3,
                64,
                if i.is_multiple_of(10) { 127 } else { 0 },
            ));
        }
        events.push(Event::note_off(t + 900 + i % 400, key));
        t += 311 + i % 97;
        i += 1;
    }
    events.sort_by_key(|e| e.offset);
    events.retain(|e| e.offset < frames);
    events
}

#[test]
fn sampler_renders_are_block_size_independent() {
    let frames = 30_000_usize;
    let score = busy_score(frames as u32);
    let whole = {
        let mut dev = busy_sampler();
        render(&mut dev, &score, frames)
    };
    assert!(whole.0.iter().any(|s| s.abs() > 0.05));
    for block in [1_usize, 7, 64, 333, 4096] {
        let mut dev = busy_sampler();
        let (mut left, mut right) = (Vec::new(), Vec::new());
        let mut start = 0;
        while start < frames {
            let n = block.min(frames - start);
            let events: Vec<Event> = score
                .iter()
                .filter(|e| (start..start + n).contains(&(e.offset as usize)))
                .map(|e| Event {
                    offset: e.offset - start as u32,
                    ..*e
                })
                .collect();
            let (l, r) = render(&mut dev, &events, n);
            left.extend(l);
            right.extend(r);
            start += n;
        }
        assert!(left == whole.0 && right == whole.1, "block size {block}");
    }
}

#[test]
fn sampler_process_and_program_install_are_allocation_free() {
    let mut dev = busy_sampler();
    dev.prepare(RATE, 128);
    let mut spare = Some(program(
        vec![dc(0.3, 5_000)],
        vec![Zone {
            loop_mode: Some(LoopMode::Continuous),
            ..zone(0, (0, 127), (1, 127))
        }],
    ));
    let mut retired = None;
    let info = find(sampler::KIND).unwrap();
    let mut left = [0.0_f32; 128];
    let mut right = [0.0_f32; 128];
    let key = [0.0_f32; 128];
    for block in 0..1500_u32 {
        let events = [
            Event::note_on(3, (30 + block % 60) as u8, 100),
            Event::note_on(20, (35 + block % 50) as u8, 120),
            Event::control_change(30, 64, if block % 6 < 3 { 127 } else { 0 }),
            Event::note_off(64, (30 + (block + 7) % 60) as u8),
            Event::note_off(100, (35 + (block + 3) % 50) as u8),
        ];
        assert_no_alloc(|| {
            if block % 3 == 0 {
                for (i, p) in info.params.iter().enumerate() {
                    let t = f64::from((block + i as u32 * 7) % 11) / 10.0;
                    dev.set_param(p.id, p.clamp(p.min + t * (p.max - p.min)));
                }
            }
            if block % 100 == 50 {
                // Install the spare program; keep the old one to install next time.
                spare = dev.swap_program(spare.take());
            }
            if block == 777 {
                retired = dev.swap_program(None);
            }
            if block == 900 {
                // `spare` is empty here: the swap at block 850 installed it into a bare device.
                spare = dev.swap_program(retired.take());
            }
            if block % 500 == 499 {
                dev.reset();
            }
            if block % 2 == 0 {
                dev.process(&mut [&mut left, &mut right], &events);
            } else {
                dev.process_sidechain(&mut [&mut left, &mut right], &[&key, &key], &events);
            }
        });
        assert!(
            left.iter().chain(&right).all(|s| s.is_finite()),
            "block {block}"
        );
    }
    assert!(dev.program().is_some());
}

#[test]
fn sampler_is_a_registered_instrument() {
    let info = find(sampler::KIND).unwrap();
    assert!(info.instrument && !info.sidechain && info.programs);
    // Only the sampler and the drum machine take programs; the flag tells a host before it
    // builds one.
    let takers: Vec<&str> = ow_dsp::all()
        .iter()
        .filter(|i| i.programs)
        .map(|i| i.kind)
        .collect();
    assert_eq!(takers, [sampler::KIND, ow_dsp::instruments::drum::KIND]);
    let mut ids: Vec<u32> = info.params.iter().map(|p| p.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), info.params.len());
    let mut dev = info.create(RATE, 256);
    let (left, _) = render(dev.as_mut(), &[Event::note_on(0, 60, 100)], 256);
    assert!(left.iter().all(|s| *s == 0.0));
    // Parameters round-trip through the state.
    dev.set_param(sampler::PARAM_GAIN, -12.0);
    let state = dev.save_state();
    let mut other = info.create(RATE, 256);
    other.load_state(&state).unwrap();
    assert_eq!(other.save_state(), state);
}

#[test]
fn sampler_programs_reject_bad_samples_and_zones() {
    assert_eq!(
        SampleData::new(vec![], RATE).unwrap_err(),
        ProgramError::Channels(0)
    );
    assert_eq!(
        SampleData::new(vec![vec![0.0; 4]; 3], RATE).unwrap_err(),
        ProgramError::Channels(3)
    );
    assert_eq!(
        SampleData::new(vec![vec![0.0; 4], vec![0.0; 5]], RATE).unwrap_err(),
        ProgramError::ChannelLengths
    );
    assert_eq!(
        SampleData::mono(vec![0.0; 4], 0.0).unwrap_err(),
        ProgramError::SampleRate
    );
    let nan = SampleData::mono(vec![f32::NAN, 1.0], RATE).unwrap();
    assert_eq!(nan.channel(0), [0.0, 1.0]);
    let missing = Program::new(vec![dc(0.1, 10)], vec![zone(1, (0, 127), (1, 127))]);
    assert_eq!(
        missing.unwrap_err(),
        ProgramError::MissingSample { zone: 0, sample: 1 }
    );
    // Numbers that make no sense are sanitised, not trusted.
    let program = Program::new(
        vec![dc(0.1, 10)],
        vec![Zone {
            volume: f64::NAN,
            pan: 500.0,
            seq_length: 0,
            ..Zone::default()
        }],
    )
    .unwrap();
    let z = program.zones()[0];
    assert_eq!((z.volume, z.pan, z.seq_length), (0.0, 100.0, 1));
}

#[test]
fn sampler_uses_the_loop_stored_with_the_sample() {
    // No loop mode on the zone: a sample with its own loop loops continuously.
    let data = SampleData::mono(sine(500.0, RATE, 2000), RATE)
        .unwrap()
        .with_loop(480, 1439);
    let mut dev = sampler_with(vec![Arc::new(data)], vec![zone(0, (0, 127), (1, 127))]);
    let (left, _) = render(&mut dev, &[Event::note_on(0, 60, 100)], 10_000);
    assert!(left[9_000..].iter().any(|s| s.abs() > 0.5));
}

#[test]
fn sampler_silent_zone_chokes_but_plays_nothing() {
    let mut dev = sampler_with(
        vec![dc(0.3, 48_000), dc(0.9, 48_000)],
        vec![
            Zone {
                loop_mode: Some(LoopMode::OneShot),
                off_by: 1,
                ..zone(0, (46, 46), (1, 127))
            },
            Zone {
                silent: true,
                group: 1,
                ..zone(1, (44, 44), (1, 127))
            },
        ],
    );
    let (left, _) = render(&mut dev, &[Event::note_on(0, 46, 100)], 1000);
    assert!(near(left[999], 0.3));
    let (left, _) = render(&mut dev, &[Event::note_on(0, 44, 100)], 1000);
    assert!(left[999] == 0.0 && left.iter().all(|s| *s <= 0.3));
    assert_eq!(dev.active_voices(), 0);
}
