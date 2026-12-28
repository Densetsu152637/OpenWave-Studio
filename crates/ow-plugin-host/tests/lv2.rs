//! LV2 hosting (Linux): the fixture bundle of `tests/plugins/lv2_gain` is built here, and every
//! test fails, not skips, when it cannot be built, scanned or loaded. Needs `liblilv-dev`.

#![cfg(target_os = "linux")]

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use ow_dsp::{Event, EventKind};
use ow_engine::export::render_project;
use ow_engine::{CompileContext, MAX_BLOCK, NodeKey, compile_project};
use ow_model::{AutomationLane, AutomationPoint, AutomationTarget, EditCommand, Editor, Project};
use ow_plugin_host::{Format, PluginCache, ScanStatus, ThreadExecutor};

use common::*;

const GAIN: &str = "lv2:urn:openwave:test:gain";
const TONE: &str = "lv2:urn:openwave:test:tone";
const LATENCY: u32 = 64;

struct Bundles {
    /// The gain and the tone.
    good: PathBuf,
    /// A plugin that aborts while being instantiated.
    crashing: PathBuf,
    /// A manifest with a syntax error.
    malformed: PathBuf,
    /// A plugin whose control port has bounds in multiples of the sample rate.
    per_rate: PathBuf,
    /// A plugin whose latency is its sample rate over 750.
    rate_latency: PathBuf,
    /// The gain and a tone whose level declares no default and a minimum of 0.2.
    no_default: PathBuf,
}

/// Builds the fixture library once and lays out the bundles.
fn bundles() -> &'static Bundles {
    static BUNDLES: OnceLock<Bundles> = OnceLock::new();
    BUNDLES.get_or_init(|| {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/plugins/lv2_gain");
        let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("lv2");
        let target = out.join("build");
        let status = Command::new(env!("CARGO"))
            .args(["build", "--release", "--locked", "--manifest-path"])
            .arg(source.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .env_remove("CARGO_BUILD_TARGET")
            .status()
            .expect("cargo runs");
        assert!(status.success(), "the LV2 fixture must build");
        let library = target.join("release/liblv2_gain.so");

        let bundle = |name: &str, manifest: String| {
            let path = out.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("manifest.ttl"), manifest).unwrap();
            std::fs::copy(source.join("ttl/plugins.ttl"), path.join("plugins.ttl")).unwrap();
            std::fs::copy(&library, path.join("liblv2_gain.so")).unwrap();
            path
        };
        let manifest = std::fs::read_to_string(source.join("ttl/manifest.ttl")).unwrap();
        let crashing = "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
            @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
            <urn:openwave:test:crash> a lv2:Plugin ; doap:name \"Crash\" ;\n\
            lv2:binary <liblv2_gain.so> .\n";
        // The tone's code, with its level declared in multiples of the sample rate.
        let per_rate = "@prefix atom: <http://lv2plug.in/ns/ext/atom#> .\n\
            @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
            @prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
            @prefix urid: <http://lv2plug.in/ns/ext/urid#> .\n\
            <urn:openwave:test:tone> a lv2:Plugin ; doap:name \"Per Rate\" ;\n\
            lv2:binary <liblv2_gain.so> ; lv2:requiredFeature urid:map ;\n\
            lv2:port [ a lv2:InputPort, atom:AtomPort ; lv2:index 0 ; lv2:symbol \"midi\" ;\n\
            lv2:name \"MIDI\" ; atom:bufferType atom:Sequence ], [\n\
            a lv2:OutputPort, lv2:AudioPort ; lv2:index 1 ; lv2:symbol \"out\" ; lv2:name \"Out\" ], [\n\
            a lv2:InputPort, lv2:ControlPort ; lv2:index 2 ; lv2:symbol \"cutoff\" ;\n\
            lv2:name \"Cutoff\" ; lv2:portProperty lv2:sampleRate ;\n\
            lv2:default 0.25 ; lv2:minimum 0.0 ; lv2:maximum 0.5 ] .\n";
        let rate_latency = "@prefix atom: <http://lv2plug.in/ns/ext/atom#> .\n\
            @prefix doap: <http://usefulinc.com/ns/doap#> .\n\
            @prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n\
            @prefix urid: <http://lv2plug.in/ns/ext/urid#> .\n\
            <urn:openwave:test:ratelatency> a lv2:Plugin ; doap:name \"Rate Latency\" ;\n\
            lv2:binary <liblv2_gain.so> ; lv2:requiredFeature urid:map ;\n\
            lv2:port [ a lv2:InputPort, lv2:AudioPort ; lv2:index 0 ; lv2:symbol \"in_l\" ;\n\
            lv2:name \"In L\" ], [ a lv2:InputPort, lv2:AudioPort ; lv2:index 1 ;\n\
            lv2:symbol \"in_r\" ; lv2:name \"In R\" ], [ a lv2:OutputPort, lv2:AudioPort ;\n\
            lv2:index 2 ; lv2:symbol \"out_l\" ; lv2:name \"Out L\" ], [\n\
            a lv2:OutputPort, lv2:AudioPort ; lv2:index 3 ; lv2:symbol \"out_r\" ;\n\
            lv2:name \"Out R\" ], [ a lv2:InputPort, lv2:ControlPort ; lv2:index 4 ;\n\
            lv2:symbol \"gain\" ; lv2:name \"Gain\" ; lv2:default 1.0 ; lv2:minimum 0.0 ;\n\
            lv2:maximum 2.0 ], [ a lv2:OutputPort, lv2:ControlPort ; lv2:index 5 ;\n\
            lv2:symbol \"latency\" ; lv2:name \"Latency\" ;\n\
            lv2:portProperty lv2:reportsLatency, lv2:integer ], [\n\
            a lv2:InputPort, atom:AtomPort ; lv2:index 6 ; lv2:symbol \"midi\" ;\n\
            lv2:name \"MIDI\" ; atom:bufferType atom:Sequence ] .\n";
        let no_default = bundle("no_default.lv2", manifest.clone());
        let plugins = std::fs::read_to_string(source.join("ttl/plugins.ttl")).unwrap();
        let without = plugins.replace(
            "lv2:default 0.5 ; lv2:minimum 0.0 ; lv2:maximum 1.0",
            "lv2:minimum 0.2 ; lv2:maximum 1.0",
        );
        assert_ne!(without, plugins, "the tone's level declaration moved");
        std::fs::write(no_default.join("plugins.ttl"), without).unwrap();

        Bundles {
            no_default,
            good: bundle("good.lv2", manifest.clone()),
            crashing: bundle("crashing.lv2", crashing.into()),
            malformed: bundle(
                "malformed.lv2",
                "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n<urn:x> a lv2:Plugin ; lv2:binary <".into(),
            ),
            per_rate: bundle("per_rate.lv2", per_rate.into()),
            rate_latency: bundle("rate_latency.lv2", rate_latency.into()),
        }
    })
}

fn cache() -> PluginCache {
    let cache = PluginCache::new(std::sync::Arc::new(ThreadExecutor::new()));
    let report = scanner().scan(&[bundles().good.clone()], false);
    assert!(report.failures().is_empty(), "{:?}", report.files);
    assert_eq!(report.plugins().len(), 2, "{:?}", report.files);
    cache.directory().set(report.plugins());
    cache
}

fn param(cache: &PluginCache, kind: &str, name: &str) -> u32 {
    let info = cache.directory().find(kind).unwrap();
    info.params.iter().find(|p| p.name == name).unwrap().id
}

#[test]
fn scan_lists_the_bundle_and_survives_bad_ones() {
    let bundles = bundles();
    let root = bundles.good.parent().unwrap().to_path_buf();
    let report = scanner().scan(&[root], true);
    let record = |path: &PathBuf| {
        report
            .files
            .iter()
            .find(|file| file.path == path.to_string_lossy())
            .unwrap_or_else(|| panic!("{path:?} was not scanned: {:?}", report.files))
    };

    let good = record(&bundles.good);
    assert_eq!(good.status, ScanStatus::Ok);
    let kinds: Vec<&str> = good.plugins.iter().map(|p| p.kind.as_str()).collect();
    assert!(kinds.contains(&GAIN) && kinds.contains(&TONE), "{kinds:?}");
    let gain = good.plugins.iter().find(|p| p.kind == GAIN).unwrap();
    assert_eq!(gain.format, Format::Lv2);
    assert!(!gain.instrument);
    assert_eq!((gain.audio_inputs, gain.audio_outputs), (2, 2));
    assert_eq!(gain.latency, LATENCY);
    assert_eq!(gain.version, "2.0");
    assert_eq!(gain.params.len(), 1);
    assert_eq!(gain.params[0].max, 2.0);
    let tone = good.plugins.iter().find(|p| p.kind == TONE).unwrap();
    assert!(tone.instrument && tone.note_input);

    let crashing = record(&bundles.crashing);
    assert!(
        matches!(crashing.status, ScanStatus::Crashed { .. }),
        "{:?}",
        crashing.status
    );
    let malformed = record(&bundles.malformed);
    assert!(
        matches!(malformed.status, ScanStatus::Failed { .. }),
        "{:?}",
        malformed.status
    );
}

fn note_on() -> Event {
    Event {
        offset: 0,
        kind: EventKind::NoteOn {
            key: 60,
            velocity: 100,
        },
    }
}

#[test]
fn state_and_controls_round_trip() {
    let cache = cache();
    let gain = param(&cache, GAIN, "Gain");
    let params = BTreeMap::from([(gain, 0.5)]);
    let first = cache.acquire(1, GAIN, &params, None, RATE, BLOCK).unwrap();
    assert_eq!(first.param_value(gain).unwrap(), Some(0.5));
    // The note flips the polarity, which only the LV2 State keeps (no port shows it).
    let mut processor = first.processor();
    run(processor.as_mut(), &impulse(), &impulse(), &[note_on()]);
    let state = first.save_state().unwrap();

    // A new instance with the state and no model values, as after a reload.
    let second = cache
        .acquire(2, GAIN, &BTreeMap::new(), Some(state), RATE, BLOCK)
        .unwrap();
    assert_eq!(second.param_value(gain).unwrap(), Some(0.5));
    let (left, right) = run(second.processor().as_mut(), &impulse(), &impulse(), &[]);
    assert_eq!(left[LATENCY as usize], -0.5);
    assert_eq!(right[LATENCY as usize], -0.5);

    // Another sample rate makes a new LV2 instance, which keeps the state.
    second.configure(96_000, BLOCK).unwrap();
    let (left, _) = run(second.processor().as_mut(), &impulse(), &impulse(), &[]);
    assert_eq!(left[LATENCY as usize], -0.5);
}

/// `livi` clamps a value to the bounds as written, so a port whose bounds are multiples of the
/// sample rate could not hold what the host would offer for it.
#[test]
fn a_port_scaled_by_the_sample_rate_is_refused() {
    let report = scanner().scan(&[bundles().per_rate.clone()], true);
    assert!(report.plugins().is_empty(), "{:?}", report.files);
    let status = &report.files[0].status;
    assert!(matches!(status, ScanStatus::Failed { .. }), "{status:?}");
    assert!(format!("{status:?}").contains("sampleRate"), "{status:?}");
}

#[test]
fn a_new_sample_rate_reports_its_latency_before_any_block() {
    const KIND: &str = "lv2:urn:openwave:test:ratelatency";
    let cache = PluginCache::new(std::sync::Arc::new(ThreadExecutor::new()));
    let report = scanner().scan(&[bundles().rate_latency.clone()], false);
    assert!(report.failures().is_empty(), "{:?}", report.files);
    cache.directory().set(report.plugins());

    let plugin = cache
        .acquire(1, KIND, &BTreeMap::new(), None, RATE, BLOCK)
        .unwrap();
    assert_eq!(plugin.processor().latency_frames(), 64);
    plugin.configure(96_000, BLOCK).unwrap();
    assert_eq!(plugin.processor().latency_frames(), 128);
}

#[test]
fn latency_reaches_delay_compensation() {
    let mut editor = Editor::new(Project::new("pdc"));
    let (_, inserts) = add_track(&mut editor, (TONE, &[]), &[(GAIN, &[])]);
    add_track(&mut editor, (TONE, &[]), &[]);
    let project = editor.project().clone();
    let ctx = CompileContext::default().with_plugins(cache());
    let compiled = compile_project(&project, &ctx, RATE, MAX_BLOCK).unwrap();

    assert_eq!(compiled.plan.output_latency(), LATENCY);
    let node = compiled.nodes.get(NodeKey::Device(inserts[0])).unwrap();
    assert_eq!(compiled.plan.latency_of(node), Some(LATENCY));
    let out = render(&mut player(compiled), 2048);
    let lag = LATENCY as usize;
    assert!(out[..lag * 2].iter().all(|s| *s == 0.0));
    assert!(out[lag * 2 + 40..].iter().any(|s| s.abs() > 0.1));
}

/// Frames of one beat at 120 BPM.
const BEAT: usize = 24_000;

#[test]
fn midi_and_automation() {
    let cache = cache();
    let gain = param(&cache, GAIN, "Gain");
    let level = param(&cache, TONE, "Level");

    // MIDI reaches the instrument as atoms, at the event's frame.
    let tone = cache
        .acquire(1, TONE, &BTreeMap::from([(level, 1.0)]), None, RATE, BLOCK)
        .unwrap();
    let mut processor = tone.processor();
    let silence = vec![0.0; BLOCK];
    let event = Event {
        offset: 10,
        ..note_on()
    };
    let (left, right) = run(processor.as_mut(), &silence, &silence, &[event]);
    assert_eq!(left[9], 0.0);
    assert_eq!(left[10], 100.0 / 127.0);
    assert_eq!(right[10], 100.0 / 127.0);
    let off = Event {
        offset: 5,
        kind: EventKind::NoteOff { key: 60 },
    };
    let (left, _) = run(processor.as_mut(), &silence, &silence, &[off]);
    assert_eq!((left[4], left[5]), (100.0 / 127.0, 0.0));
    cache.clear();

    // A lane ramp on the gain's control port moves the output.
    let mut editor = Editor::new(Project::new("automation"));
    let (_, inserts) = add_track(
        &mut editor,
        (TONE, &[(level, 1.0)]),
        &[(GAIN, &[(gain, 1.0)])],
    );
    let lane = editor.alloc_id().unwrap();
    editor
        .apply(EditCommand::AddLane {
            lane: AutomationLane {
                id: lane,
                target: AutomationTarget::Device {
                    device: inserts[0],
                    param: gain,
                },
                points: [(0.0, 0.2), (1.0, 0.2), (2.0, 1.8)]
                    .iter()
                    .map(|&(beat, value)| AutomationPoint::linear(beat, value))
                    .collect(),
                enabled: true,
            },
        })
        .unwrap();
    let ctx = CompileContext::default().with_plugins(cache);
    let out = render_project(editor.project(), &ctx, 3 * BEAT).unwrap();
    let at = |frame: usize| out[frame * 2];
    let unit = at(BEAT / 2) / 0.2;
    assert!(unit > 0.1, "{unit}");
    assert!((at(5 * BEAT / 2) / unit - 1.8).abs() < 1e-3);
    let middle = at(3 * BEAT / 2) / unit;
    assert!((0.9..1.1).contains(&middle), "{middle}");
}

/// `livi` starts a port without `lv2:default` at 0, outside its bounds; the panel shows the
/// host's default, so the plugin gets it too.
#[test]
fn a_control_without_a_declared_default_starts_at_the_host_default() {
    let cache = PluginCache::new(std::sync::Arc::new(ThreadExecutor::new()));
    let report = scanner().scan(&[bundles().no_default.clone()], true);
    assert!(report.failures().is_empty(), "{:?}", report.files);
    cache.directory().set(report.plugins());
    let level = param(&cache, TONE, "Level");
    let tone = cache
        .acquire(1, TONE, &BTreeMap::new(), None, RATE, BLOCK)
        .unwrap();
    let value = tone.param_value(level).unwrap().expect("a control value");
    assert!((value - 0.2).abs() < 1e-6, "{value}");
}
