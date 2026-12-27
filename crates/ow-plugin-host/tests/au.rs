//! Audio Units: Apple's own units, an AUv3 unit registered by the test and two components that
//! crash and hang. macOS only; on other systems this binary holds no test.

#![cfg(target_os = "macos")]

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use ow_dsp::{Event, EventKind};
use ow_engine::automation::DEVICE_GRAIN;
use ow_engine::export::render_project;
use ow_engine::{CompileContext, MAX_BLOCK, compile_project};
use ow_model::{
    AutomationLane, AutomationPoint, AutomationTarget, DeviceId, EditCommand, Editor, LaneId,
    Project,
};
use ow_plugin_fixtures::{
    AU_CRASH_ID, AU_FIXTURE_ID, AU_HANG_ID, AU_LATENCY, AU_PARAM_GAIN, AU_PARAM_POLARITY,
    PARAM_LEVEL, au_unit,
};
use ow_plugin_host::au::{REGISTRY, registry_paths};
use ow_plugin_host::{EditPhase, PluginCache, PluginProcessor, ScanStatus, ThreadExecutor, scan};

use common::*;

const LOWPASS: &str = "au:aufx:lpas:appl";
const SAMPLER: &str = "au:aumu:samp:appl";
/// `kLowPassParam_CutoffFrequency`, in hertz.
const CUTOFF: u32 = 0;
/// Frames of one beat at 120 BPM.
const BEAT: usize = 24_000;

/// The AUv3 fixture's hooks act on the instance made last, so the tests that make one run one at
/// a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fixture_kind() -> String {
    format!("au:{AU_FIXTURE_ID}")
}

/// Adds the units `kinds` to the cache's directory, read in this process.
fn add_units(cache: &PluginCache, kinds: &[&str]) {
    au_unit::register();
    let mut plugins = cache.directory().all();
    for kind in kinds {
        plugins.extend(scan::scan_in_process(Path::new(kind)).expect(kind));
    }
    cache.directory().set(plugins);
}

fn au_cache(kinds: &[&str]) -> PluginCache {
    let cache = PluginCache::new(Arc::new(ThreadExecutor::new()));
    add_units(&cache, kinds);
    cache
}

fn sine(hertz: f32, start: usize) -> Vec<f32> {
    (start..start + BLOCK)
        .map(|n| 0.5 * (std::f32::consts::TAU * hertz * n as f32 / RATE as f32).sin())
        .collect()
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

/// The level of a 5 kHz sine after the processor, once its filter has settled.
fn level_at_5k(processor: &mut dyn PluginProcessor) -> f32 {
    let mut level = 0.0;
    for block in 0..16 {
        let input = sine(5000.0, block * BLOCK);
        level = rms(&run(processor, &input, &input, &[]).0);
    }
    level
}

#[test]
fn processing_parameters_and_state_round_trip_with_apple_lowpass() {
    let cache = au_cache(&[LOWPASS]);
    let params = |cutoff: f64| BTreeMap::from([(CUTOFF, cutoff)]);
    let plugin = cache
        .acquire(1, LOWPASS, &params(12_000.0), None, RATE, BLOCK)
        .unwrap();
    let mut processor = plugin.processor();
    let open = level_at_5k(processor.as_mut());
    assert!(open > 0.25, "a 5 kHz sine passes a 12 kHz low-pass: {open}");

    plugin.set_params(&params(100.0));
    let closed = level_at_5k(processor.as_mut());
    assert!(closed < 0.05, "a 100 Hz low-pass removes it: {closed}");
    let value = plugin.param_value(CUTOFF).unwrap().unwrap();
    assert!((value - 100.0).abs() < 0.5, "{value}");

    let state = plugin.save_state().unwrap();
    assert!(!state.is_empty());
    let restored = cache
        .acquire(2, LOWPASS, &BTreeMap::new(), Some(state), RATE, BLOCK)
        .unwrap();
    let value = restored.param_value(CUTOFF).unwrap().unwrap();
    assert!((value - 100.0).abs() < 0.5, "restored: {value}");
    assert!(level_at_5k(restored.processor().as_mut()) < 0.05);
}

#[test]
fn notes_reach_apple_ausampler() {
    let cache = au_cache(&[SAMPLER]);
    assert!(cache.directory().find(SAMPLER).unwrap().instrument);
    let plugin = cache
        .acquire(1, SAMPLER, &BTreeMap::new(), None, RATE, BLOCK)
        .unwrap();
    let mut processor = plugin.processor();
    let silence = vec![0.0; BLOCK];
    let before = run(processor.as_mut(), &silence, &silence, &[]).0;
    assert!(rms(&before) < 1e-6, "{}", rms(&before));

    let note = Event {
        offset: 0,
        kind: EventKind::NoteOn {
            key: 60,
            velocity: 127,
        },
    };
    let mut heard = rms(&run(processor.as_mut(), &silence, &silence, &[note]).0);
    for _ in 0..16 {
        heard = heard.max(rms(&run(processor.as_mut(), &silence, &silence, &[]).0));
    }
    assert!(heard > 0.01, "the note is audible: {heard}");
}

#[test]
fn view_changes_reach_the_project_as_edits() {
    let _serial = serial();
    let kind = fixture_kind();
    let cache = au_cache(&[&kind]);
    let (sender, receiver) = mpsc::channel();
    cache.set_edit_sink(Arc::new(move |device, edit| {
        let _ = sender.send((device, edit));
    }));
    let plugin = cache
        .acquire(7, &kind, &BTreeMap::new(), None, RATE, BLOCK)
        .unwrap();

    // What the host writes itself is not reported back.
    plugin.set_params(&BTreeMap::from([(AU_PARAM_GAIN, 1.5)]));
    assert!(receiver.recv_timeout(Duration::from_millis(300)).is_err());

    au_unit::simulate_edit(AU_PARAM_GAIN, 0.0, 0);
    au_unit::simulate_edit(AU_PARAM_GAIN, 0.5, 1);
    au_unit::simulate_edit(AU_PARAM_GAIN, 0.0, 2);
    let mut edits = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while edits.len() < 3 && Instant::now() < deadline {
        plugin.service();
        if let Ok(edit) = receiver.recv_timeout(Duration::from_millis(20)) {
            edits.push(edit);
        }
    }
    let seen: Vec<_> = edits
        .iter()
        .map(|(device, edit)| (*device, edit.param, edit.phase))
        .collect();
    assert_eq!(
        seen,
        [
            (7, AU_PARAM_GAIN, EditPhase::Begin),
            (7, AU_PARAM_GAIN, EditPhase::Change),
            (7, AU_PARAM_GAIN, EditPhase::End),
        ]
    );
    assert_eq!(edits[1].1.value, 0.5);
}

/// A CLAP tone (a constant level) on a MIDI track into one Audio Unit, with a lane on the unit.
fn song(insert: &str, param: u32, set: f64, points: &[(f64, f64)]) -> (Editor, DeviceId) {
    let mut editor = Editor::new(Project::new("au"));
    let (_, inserts) = add_track(
        &mut editor,
        (&tone_kind(), &[(PARAM_LEVEL, 1.0)]),
        &[(insert, &[(param, set)])],
    );
    let device = inserts[0];
    if !points.is_empty() {
        let id: LaneId = editor.alloc_id().unwrap();
        editor
            .apply(EditCommand::AddLane {
                lane: AutomationLane {
                    id,
                    target: AutomationTarget::Device { device, param },
                    points: points
                        .iter()
                        .map(|&(beat, value)| AutomationPoint::linear(beat, value))
                        .collect(),
                    enabled: true,
                },
            })
            .unwrap();
    }
    (editor, device)
}

/// The left channel of `frames` frames of the project, live and exported.
fn live_and_export(
    project: &Project,
    cache: &PluginCache,
    frames: usize,
) -> [(&'static str, Vec<f32>); 2] {
    let ctx = CompileContext::default().with_plugins(cache.clone());
    let compiled = compile_project(project, &ctx, RATE, MAX_BLOCK).unwrap();
    let live = render(&mut player(compiled), frames);
    let export = render_project(project, &ctx.for_offline(), frames).unwrap();
    [("live", live), ("export", export)]
        .map(|(path, out)| (path, out.iter().step_by(2).copied().collect()))
}

#[test]
fn automation_ramp_moves_an_au_parameter_live_and_in_the_export() {
    let _serial = serial();
    let kind = fixture_kind();
    let cache = fixture_cache();
    add_units(&cache, &[&kind]);
    let (editor, _) = song(&kind, AU_PARAM_GAIN, 1.0, &[]);
    let [(_, flat), _] = live_and_export(&editor.project().clone(), &cache, 4096);
    let unit = flat[3000];
    assert!(unit > 0.1, "{unit}");
    cache.clear();

    let (editor, _) = song(
        &kind,
        AU_PARAM_GAIN,
        1.0,
        &[(0.0, 0.2), (1.0, 0.2), (2.0, 1.8)],
    );
    for (path, out) in live_and_export(&editor.project().clone(), &cache, 3 * BEAT) {
        let at = |frame: usize| out[frame] / unit;
        assert!(
            (at(BEAT / 2) - 0.2).abs() < 1e-4,
            "{path}: {}",
            at(BEAT / 2)
        );
        assert!(
            (at(5 * BEAT / 2) - 1.8).abs() < 1e-4,
            "{path}: {}",
            at(5 * BEAT / 2)
        );
        let changes: Vec<usize> = (BEAT + 256..2 * BEAT - 256)
            .filter(|&frame| out[frame] != out[frame - 1])
            .collect();
        assert!(changes.len() > 100, "{path}: {} changes", changes.len());
        let gap = changes.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(gap <= DEVICE_GRAIN, "{path}: {gap} frames between changes");
    }
}

#[test]
fn automation_ramp_on_apple_lowpass_changes_the_output() {
    let cache = fixture_cache();
    add_units(&cache, &[LOWPASS, SAMPLER]);
    let (editor, _) = song(
        LOWPASS,
        CUTOFF,
        12_000.0,
        &[(0.0, 12_000.0), (1.0, 12_000.0), (2.0, 20.0)],
    );
    // The fixture tone is a constant level, which a low-pass passes at any cutoff: play Apple's
    // sampler (a sine at the note's pitch) instead.
    let instrument = editor.project().tracks[0].instrument.unwrap();
    let mut project = editor.project().clone();
    let device = project.devices.get_mut(&instrument).unwrap();
    device.kind = SAMPLER.into();
    device.params.clear();
    for (path, out) in live_and_export(&project, &cache, 3 * BEAT) {
        let open = rms(&out[BEAT / 2..BEAT]);
        let closed = rms(&out[5 * BEAT / 2..3 * BEAT]);
        assert!(open > 0.01, "{path}: {open}");
        assert!(closed < 0.2 * open, "{path}: {open} then {closed}");
    }
}

#[test]
fn auv3_in_process_unit_processes_and_round_trips_full_state() {
    let _serial = serial();
    let kind = fixture_kind();
    let cache = au_cache(&[&kind]);
    let params = BTreeMap::from([(AU_PARAM_GAIN, 0.5), (AU_PARAM_POLARITY, 1.0)]);
    let plugin = cache.acquire(1, &kind, &params, None, RATE, BLOCK).unwrap();
    let mut processor = plugin.processor();
    let (out, _) = run(processor.as_mut(), &impulse(), &impulse(), &[]);
    assert_eq!(out[AU_LATENCY as usize], -0.5);
    assert_eq!(out.iter().filter(|&&x| x != 0.0).count(), 1);

    au_unit::set_marker(42.0);
    let state = plugin.save_state().unwrap();
    plugin.set_params(&BTreeMap::from([(AU_PARAM_GAIN, 2.0)]));
    plugin.load_state(&state).unwrap();
    assert_eq!(plugin.param_value(AU_PARAM_GAIN).unwrap(), Some(0.5));

    let restored = cache
        .acquire(2, &kind, &BTreeMap::new(), Some(state), RATE, BLOCK)
        .unwrap();
    assert_eq!(restored.param_value(AU_PARAM_GAIN).unwrap(), Some(0.5));
    assert_eq!(restored.param_value(AU_PARAM_POLARITY).unwrap(), Some(1.0));
    assert_eq!(au_unit::marker(), Some(42.0));
}

#[test]
fn latency_of_an_au_reaches_delay_compensation() {
    let _serial = serial();
    let kind = fixture_kind();
    let cache = fixture_cache();
    add_units(&cache, &[&kind]);
    assert_eq!(cache.directory().find(&kind).unwrap().latency, AU_LATENCY);
    let (editor, device) = song(&kind, AU_PARAM_GAIN, 1.0, &[]);
    let ctx = CompileContext::default().with_plugins(cache.clone());
    let compiled = compile_project(editor.project(), &ctx, RATE, MAX_BLOCK).unwrap();
    assert_eq!(cache.get(device.0).unwrap().latency_frames(), AU_LATENCY);
    assert_eq!(compiled.plan.output_latency(), AU_LATENCY);
}

/// The bad component in the user's Components folder, where the registry finds it; removed again.
struct Installed(PathBuf);

impl Installed {
    fn new() -> Self {
        let home = std::env::var_os("HOME").expect("HOME");
        let target = PathBuf::from(home)
            .join("Library/Audio/Plug-Ins/Components")
            .join(ow_plugin_fixtures::AU_BAD_FILE);
        let source = ow_plugin_fixtures::au_bad_path();
        for file in ["Contents/Info.plist", "Contents/MacOS/ow-fixture-bad"] {
            let to = target.join(file);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(source.join(file), &to).expect(file);
        }
        Self(target)
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn scan_lists_apple_units_and_blacklists_bad_ones() {
    let _installed = Installed::new();
    let bad = [AU_CRASH_ID, AU_HANG_ID].map(|id| PathBuf::from(format!("{REGISTRY}{id}")));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !bad.iter().all(|path| registry_paths().contains(path)) {
        assert!(
            Instant::now() < deadline,
            "the registry does not list the installed component"
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    let dir = tempfile::tempdir().unwrap();
    let scanner = scanner().with_cache(dir.path().join("cache.json"));
    let roots = [PathBuf::from(REGISTRY)];
    let report = scanner.scan(&roots, false);
    let record = |path: &str| {
        report
            .files
            .iter()
            .find(|file| file.path == path)
            .unwrap_or_else(|| panic!("{path} is not listed"))
    };
    for kind in [LOWPASS, SAMPLER] {
        let file = record(kind);
        assert!(file.status.is_ok(), "{kind}: {:?}", file.status);
        assert_eq!(file.plugins[0].kind, kind);
        assert_eq!(file.plugins[0].vendor, "Apple");
    }
    let crashed = record(&format!("{REGISTRY}{AU_CRASH_ID}"));
    assert!(
        matches!(crashed.status, ScanStatus::Crashed { .. }),
        "{:?}",
        crashed.status
    );
    let hung = record(&format!("{REGISTRY}{AU_HANG_ID}"));
    assert_eq!(hung.status, ScanStatus::TimedOut);

    // Blacklisted: a second scan starts no child for any unit it has seen.
    let again = scanner.scan(&roots, false);
    assert_eq!(again.scanned, 0, "{:?}", again.failures());
}
