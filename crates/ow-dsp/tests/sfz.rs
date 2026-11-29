//! The SFZ-subset reader on a fixture: headers and inheritance, comments, `default_path`,
//! `#define`, note names, warnings for unsupported input, and a program built from it that plays
//! the mapped zones. Run with `cargo test -p ow-dsp sfz`.

use std::sync::Arc;

use ow_dsp::instruments::sampler::sfz::{self, SfzMap};
use ow_dsp::instruments::sampler::{LoadedProgram, LoopMode, OffMode, SampleData, Sampler};
use ow_dsp::{Device, Event};

const FIXTURE: &str = include_str!("fixtures/sfz_subset.sfz");
const RATE: f32 = 48_000.0;

/// Every sample the fixture names, in order of first use.
const PATHS: [&str; 13] = [
    "samples/piano_c3_soft.wav",
    "samples/piano_f3_soft.wav",
    "samples/piano_c3_loud.wav",
    "samples/piano_f3_loud.wav",
    "samples/Snare Hits/snare 1.wav",
    "samples/Snare Hits/snare 2.wav",
    "samples/Snare Hits/snare 3.wav",
    "samples/hat_closed.wav",
    "samples/hat_open.wav",
    "samples/hat_choke.wav",
    "samples/hat_choke0.wav",
    "*silence",
    "samples/pad.wav",
];

/// The 1-based line of the fixture that contains `text`.
fn line_of(text: &str) -> usize {
    FIXTURE.lines().position(|l| l.contains(text)).unwrap() + 1
}

fn region<'a>(map: &'a SfzMap, path: &str) -> &'a sfz::SfzRegion {
    map.regions.iter().find(|r| r.sample == path).unwrap()
}

#[test]
fn sfz_fixture_maps_regions_with_inheritance() {
    let map = sfz::parse(FIXTURE);
    // The silent hat regions and `*silence` are never loaded, so they are not listed.
    let loaded: Vec<&str> = PATHS
        .iter()
        .copied()
        .filter(|p| !p.contains("hat_choke") && !p.starts_with('*'))
        .collect();
    assert_eq!(map.sample_paths(), loaded);

    // The soft layer: the group's velocities and volume, the global release, note names.
    let c3 = region(&map, PATHS[0]);
    assert_eq!(c3.line, line_of("piano_c3_soft"));
    let z = c3.zone;
    assert_eq!((z.lokey, z.hikey, z.keycenter), (48, 52, 48));
    assert_eq!((z.lovel, z.hivel), (1, 63));
    assert_eq!((z.volume, z.amp_veltrack), (-6.0, 0.0));
    assert_eq!(z.envelope.release, Some(0.05));
    let f3 = region(&map, PATHS[1]).zone;
    assert_eq!(
        (f3.lokey, f3.hikey, f3.keycenter, f3.tune),
        (53, 60, 54, -10.0)
    );

    // The loud layer: a fresh group (no soft volume), its own release.
    let loud = region(&map, PATHS[2]).zone;
    assert_eq!((loud.lovel, loud.hivel, loud.volume), (64, 127, 0.0));
    assert_eq!(loud.envelope.release, Some(0.2));
    assert_eq!(loud.amp_veltrack, 0.0, "the global still applies");
    assert_eq!(region(&map, PATHS[3]).zone.pan, -50.0);

    // The snares: a `#define`d key, round robin, one-shot and a self-choking group.
    for (i, path) in PATHS[4..7].iter().enumerate() {
        let z = region(&map, path).zone;
        assert_eq!((z.lokey, z.hikey, z.keycenter), (38, 38, 38));
        assert_eq!((z.seq_length, z.seq_position), (3, i as u32 + 1));
        assert_eq!(z.loop_mode, Some(LoopMode::OneShot));
        assert_eq!((z.group, z.off_by, z.off_mode), (2, 2, OffMode::Fast));
        assert_eq!(z.transpose, 0, "the later <master> does not reach back");
    }

    // The pad: the <master> transpose, loop and play range, envelope overrides.
    // The hats: `end=-1` and `end=0` make silent zones that keep their choke group.
    for path in &PATHS[9..11] {
        let z = region(&map, path).zone;
        assert!(z.silent && z.end.is_none(), "{path}");
        assert_eq!((z.group, z.off_by), (3, 3));
    }
    assert!(!region(&map, PATHS[8]).zone.silent);
    assert_eq!(region(&map, PATHS[9]).zone.lokey, 44);
    assert!(map.regions.iter().all(|r| !r.sample.contains("never")));
    // A seq_position past seq_length is clamped.
    let clamped = map
        .regions
        .iter()
        .find(|r| r.zone.lokey == 86)
        .unwrap()
        .zone;
    assert_eq!((clamped.seq_length, clamped.seq_position), (2, 2));

    assert!(
        region(&map, "*silence").zone.silent,
        "no `default_path` on `*silence`"
    );

    let pad = region(&map, PATHS[12]).zone;
    assert_eq!(
        (pad.lokey, pad.hikey, pad.keycenter, pad.transpose),
        (72, 84, 78, -12)
    );
    assert_eq!(pad.loop_mode, Some(LoopMode::Continuous));
    assert_eq!((pad.loop_start, pad.loop_end), (Some(100), Some(899)));
    assert_eq!((pad.offset, pad.end), (10, Some(999)));
    assert_eq!(pad.envelope.attack, Some(0.2));
    assert_eq!(pad.envelope.sustain, Some(0.5));
    assert_eq!(pad.envelope.release, Some(0.05));
}

#[test]
fn sfz_fixture_reports_unsupported_input_as_warnings() {
    let map = sfz::parse(FIXTURE);
    let warnings: Vec<(usize, &str)> = map
        .warnings
        .iter()
        .map(|w| (w.line, w.message.as_str()))
        .collect();
    let expect = |line: usize, needle: &str| {
        assert!(
            warnings
                .iter()
                .any(|(l, m)| *l == line && m.contains(needle)),
            "no warning about {needle} on line {line}: {warnings:?}"
        );
    };
    let rand_line = line_of("lorand");
    expect(rand_line, "`lorand`");
    expect(rand_line, "`hirand`");
    expect(line_of("trigger=release"), "trigger=release");
    expect(line_of("lokey=85"), "no `sample`");
    expect(line_of("<curve>"), "<curve>");
    let keyless = map
        .warnings
        .iter()
        .find(|w| w.line == line_of("never.wav"))
        .unwrap();
    assert_eq!(
        keyless.message,
        "region is never triggered by a key (`lokey`/`hikey`/`key` -1) and is skipped"
    );
    expect(
        line_of("seq_position=5"),
        "`seq_position=5` is past `seq_length=2`",
    );
    assert_eq!(warnings.len(), 7, "{warnings:?}");
    assert!(
        map.warnings[0]
            .to_string()
            .starts_with(&format!("line {rand_line}: "))
    );
}

/// A program from the fixture whose samples are constants: sample `i` of [`PATHS`] holds
/// `(i + 1) / 10`, so a level names the zone that played.
fn fixture_sampler() -> (Sampler, Vec<sfz::SfzWarning>) {
    let (program, warnings) = sfz::parse(FIXTURE)
        .into_program(|path| {
            let i = PATHS
                .iter()
                .position(|p| *p == path)
                .ok_or("unknown path")?;
            let value = (i + 1) as f32 / 10.0;
            Ok::<_, &str>(Arc::new(
                SampleData::mono(vec![value; 48_000], RATE).unwrap(),
            ))
        })
        .unwrap();
    // The three silent regions share one empty sample instead of loading theirs.
    assert_eq!(program.samples().len(), PATHS.len() - 2);
    assert_eq!(program.zones().len(), 14);
    let mut dev = Sampler::new();
    dev.prepare(RATE, 1024);
    assert!(
        dev.swap_program(Some(LoadedProgram::boxed(Arc::new(program))))
            .is_none()
    );
    (dev, warnings)
}

fn play(dev: &mut Sampler, key: u8, velocity: u8) -> (f32, f32) {
    let mut left = vec![0.0; 600];
    let mut right = vec![0.0; 600];
    dev.process(
        &mut [&mut left, &mut right],
        &[Event::note_on(0, key, velocity)],
    );
    (left[599], right[599])
}

#[test]
fn sfz_fixture_program_plays_the_mapped_zones() {
    let (mut dev, warnings) = fixture_sampler();
    assert_eq!(warnings.len(), 7, "only the parser's warnings");
    let six_db_down = 10.0_f32.powf(-6.0 / 20.0);
    let close = |got: f32, want: f32| (got - want).abs() < 1.0e-5;
    let mut fresh = |key, velocity| {
        dev.reset();
        play(&mut dev, key, velocity)
    };
    assert!(
        close(fresh(48, 63).0, 0.1 * six_db_down),
        "soft c3 at its top velocity"
    );
    assert!(
        close(fresh(52, 64).0, 0.3),
        "loud c3 at its bottom velocity"
    );
    assert!(close(fresh(53, 30).0, 0.2 * six_db_down), "soft f3");
    let (l, r) = fresh(60, 127);
    assert!(l > 0.5 && r < 0.25, "loud f3, panned left: {l} {r}");
    assert_eq!(fresh(61, 100), (0.0, 0.0), "between the piano and the pad");
    assert_eq!(fresh(85, 100), (0.0, 0.0), "the region without a sample");

    // The snares take turns, each choking the one before.
    dev.reset();
    let hits: Vec<f32> = (0..4).map(|_| play(&mut dev, 38, 100).0).collect();
    for (got, want) in hits.iter().zip([0.5, 0.6, 0.7, 0.5]) {
        assert!(close(*got, want), "{hits:?}");
    }

    // Each silent choke region stops a ringing open hat and plays nothing itself.
    for choke in [43, 44, 45] {
        dev.reset();
        assert!(close(play(&mut dev, 46, 100).0, 0.9), "the open hat rings");
        assert_eq!(play(&mut dev, choke, 100), (0.0, 0.0), "key {choke}");
        assert_eq!(dev.active_voices(), 0);
    }
    assert!(
        close(fresh_level(&mut dev, 42), 0.8),
        "the closed hat plays"
    );
}

fn fresh_level(dev: &mut Sampler, key: u8) -> f32 {
    dev.reset();
    play(dev, key, 100).0
}

#[test]
fn sfz_regions_use_the_sfz_envelope_defaults() {
    let map = sfz::parse("<region> sample=a.wav <region> sample=b.wav ampeg_release=2");
    assert_eq!(map.regions[0].zone.envelope, sfz::SFZ_ENVELOPE);
    assert_eq!(map.regions[1].zone.envelope.release, Some(2.0));
    assert_eq!(map.regions[1].zone.envelope.sustain, Some(1.0));
    let (program, _) = map
        .into_program(|_| {
            Ok::<_, &str>(Arc::new(SampleData::mono(vec![1.0; 48_000], RATE).unwrap()))
        })
        .unwrap();
    let mut dev = Sampler::new();
    dev.prepare(RATE, 4096);
    dev.swap_program(Some(LoadedProgram::boxed(Arc::new(program))));
    // The device's own envelope is slow; the SFZ zone ignores it: an instant attack and a 1 ms
    // release.
    dev.set_param(ow_dsp::instruments::sampler::PARAM_ATTACK, 1.0);
    dev.set_param(ow_dsp::instruments::sampler::PARAM_RELEASE, 10.0);
    let mut left = vec![0.0; 2_000];
    let mut right = vec![0.0; 2_000];
    let events = [Event::note_on(0, 60, 127), Event::note_off(1_000, 60)];
    dev.process(&mut [&mut left, &mut right], &events);
    // Two zones (a and b) sound; b releases over 2 s, a is gone within a few ms.
    assert!((left[10] - 2.0).abs() < 1.0e-6, "{}", left[10]);
    assert!(left[1_200] > 0.97 && left[1_200] < 1.0, "{}", left[1_200]);
}

#[test]
fn sfz_samples_that_fail_to_load_drop_their_regions() {
    let (program, warnings) = sfz::parse(FIXTURE)
        .into_program(|path| {
            if path.contains("snare") {
                Err(format!("cannot open {path}"))
            } else {
                Ok(Arc::new(SampleData::mono(vec![0.1; 100], RATE).unwrap()))
            }
        })
        .unwrap();
    assert_eq!(program.zones().len(), 11);
    let failures: Vec<_> = warnings
        .iter()
        .filter(|w| w.message.contains("could not be loaded"))
        .collect();
    assert_eq!(failures.len(), 3);
    assert_eq!(failures[0].line, line_of("snare 1"));
}

#[test]
fn sfz_parse_never_fails_on_damaged_text() {
    let text = "<region sample=a.wav\n<region> = lokey= hikey=300 key=zz sample=\n\
                stray words <group> lovel=x seq_length=0 loop_mode=sideways\n\
                #define NOPE\n#include \"other.sfz\"\n<region> sample=b.wav /* open\n";
    let map = sfz::parse(text);
    // Only `b.wav` makes a region; the second region lost its sample to an empty value.
    assert_eq!(map.sample_paths(), ["b.wav"]);
    // A generator other than `*silence` plays silence, with a warning, without the loader.
    let (program, warnings) = sfz::parse("<region> sample=*sine")
        .into_program(|_| Err::<Arc<SampleData>, _>("never called"))
        .unwrap();
    assert_eq!(program.zones().len(), 1);
    assert!(warnings[0].message.contains("`*sine` is not supported"));
    for needle in [
        "unclosed header",
        "unexpected text `=`",
        "`hikey`",
        "`key`",
        "`sample`",
        "unexpected text `stray`",
        "`lovel`",
        "`seq_length`",
        "`loop_mode`",
        "#define",
        "#include",
        "no `sample`",
    ] {
        assert!(
            map.warnings.iter().any(|w| w.message.contains(needle)),
            "{needle}: {:?}",
            map.warnings
        );
    }
}

#[test]
fn sfz_header_order_resets_inherited_opcodes() {
    let text = "<global> volume=-3 <master> pan=20 <group> tune=5\n\
                <region> sample=a.wav\n\
                <group> <region> sample=b.wav\n\
                <master> <region> sample=c.wav\n\
                <global> <region> sample=d.wav\n\
                <region> sample=e.wav volume=1 <control> default_path=x/ <region> sample=f.wav";
    let map = sfz::parse(text);
    assert_eq!(map.warnings, []);
    let get = |path: &str| region(&map, path).zone;
    let a = get("a.wav");
    assert_eq!((a.volume, a.pan, a.tune), (-3.0, 20.0, 5.0));
    let b = get("b.wav");
    assert_eq!((b.volume, b.pan, b.tune), (-3.0, 20.0, 0.0));
    let c = get("c.wav");
    assert_eq!((c.volume, c.pan, c.tune), (-3.0, 0.0, 0.0));
    let d = get("d.wav");
    assert_eq!((d.volume, d.pan), (0.0, 0.0));
    assert_eq!(get("e.wav").volume, 1.0);
    assert_eq!(get("x/f.wav").volume, 0.0);
}

#[test]
fn sfz_choke_only_regions_need_no_loadable_sample() {
    // Every sample but the open hat fails to load, `*silence` included were it asked for.
    let (program, warnings) = sfz::parse(FIXTURE)
        .into_program(|path| {
            assert_ne!(path, sfz::SILENCE, "the loader never sees `*silence`");
            if path == PATHS[8] {
                Ok(Arc::new(SampleData::mono(vec![0.9; 48_000], RATE).unwrap()))
            } else {
                Err("missing")
            }
        })
        .unwrap();
    assert!(warnings.iter().all(|w| !w.message.contains("hat_choke")));
    let mut dev = Sampler::new();
    dev.prepare(RATE, 1024);
    dev.swap_program(Some(LoadedProgram::boxed(Arc::new(program))));
    for choke in [43, 44, 45] {
        dev.reset();
        assert_eq!(play(&mut dev, 46, 100).0, 0.9);
        assert_eq!(play(&mut dev, choke, 100), (0.0, 0.0), "key {choke}");
        assert_eq!(dev.active_voices(), 0);
    }
}
