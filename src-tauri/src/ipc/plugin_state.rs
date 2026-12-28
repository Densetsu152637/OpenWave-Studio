//! Hosted plugins through the control layer (slice M8): a parameter edit reaches the running
//! plugin without a recompile and without a new instance, and a plugin's state is saved with the
//! project and restored when it is opened, without adding an undo step or making the project
//! dirty.

use std::sync::Arc;

use ow_engine::{MAX_BLOCK, compile_project};
use ow_ipc::{EditCommand, UiCommand};
use ow_model::{Device, DeviceId, Owned, Strip, Track, TrackId, TrackKind};
use ow_plugin_fixtures::{GAIN_ID, PARAM_GAIN, PARAM_POLARITY};
use ow_plugin_host::{HostedPlugin, PluginCache, ThreadExecutor, decode_state, scan};

use super::control::PlanTarget;
use super::mvp::{CompilingTarget, command, edit};
use super::{IpcState, lock};

const KIND: &str = "clap:com.openwave.fixture.gain";
const VST3_KIND: &str = "vst3:4F574658565354334741494E50524F43";

/// The fixture plugins' test hooks act on whichever instance was made last and their queues are
/// shared by every instance in the process, so the tests that host fixtures run one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A cache whose directory holds the fixture plugins (CLAP and VST3), scanned in this process
/// (the scanner child has its own tests in `ow-plugin-host`).
fn fixture_cache() -> PluginCache {
    let cache = PluginCache::new(Arc::new(ThreadExecutor::new()));
    let mut plugins =
        scan::scan_in_process(&ow_plugin_fixtures::gain_path()).expect("scan fixtures");
    plugins.extend(scan::scan_in_process(&ow_plugin_fixtures::vst3_path()).expect("scan vst3"));
    cache.directory().set(plugins);
    cache
}

/// An audio track whose only insert is the fixture gain plugin; returns the plugin's device id.
fn add_gain_track(state: &IpcState, target: &dyn PlanTarget) -> DeviceId {
    add_plugin_track(state, target, KIND)
}

/// An audio track whose only insert is the plugin `kind`; returns the plugin's device id.
fn add_plugin_track(state: &IpcState, target: &dyn PlanTarget, kind: &str) -> DeviceId {
    let ids = command(state, target, UiCommand::AllocIds { count: 2 });
    let (track, device) = (TrackId(ids[0]), DeviceId(ids[1]));
    edit(
        state,
        target,
        EditCommand::InsertTrack {
            index: 0,
            bundle: Box::new(Owned {
                item: Track {
                    id: track,
                    name: "Audio".into(),
                    color: 0,
                    kind: TrackKind::Audio,
                    strip: Strip {
                        inserts: vec![device],
                        ..Strip::default()
                    },
                    instrument: None,
                    input: None,
                    monitor: Default::default(),
                },
                clips: vec![],
                devices: vec![Device {
                    id: device,
                    kind: kind.into(),
                    name: "Gain".into(),
                    enabled: true,
                    params: Default::default(),
                    state: vec![],
                    sidechain: None,
                }],
                lanes: vec![],
            }),
        },
    );
    device
}

/// Lets the queued parameter edits reach the plugin by running one block through it, then
/// reads the plugin's own value.
fn value_after_a_block(plugin: &Arc<dyn HostedPlugin>, param: u32) -> f64 {
    let mut processor = plugin.processor();
    let mut left = vec![0.0; 64];
    let mut right = vec![0.0; 64];
    processor.process(&mut [&mut left, &mut right], &[]);
    plugin.param_value(param).unwrap().unwrap()
}

fn set_param(state: &IpcState, target: &dyn PlanTarget, device: DeviceId, param: u32, value: f64) {
    edit(
        state,
        target,
        EditCommand::SetDeviceParam {
            device,
            param,
            value: Some(value),
        },
    );
}

#[test]
fn plugin_state_a_parameter_edit_needs_no_recompile_and_keeps_the_instance() {
    let _serial = serial();
    let cache = fixture_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_gain_track(&state, &target);
    let compiles = target.applied.borrow().len();
    let instances = cache.instances_created();
    let plugin = cache.get(device.0).expect("the plugin was instantiated");
    assert_eq!(plugin.info().id, GAIN_ID);

    set_param(&state, &target, device, PARAM_GAIN, 0.5);
    set_param(&state, &target, device, PARAM_POLARITY, 1.0);
    assert_eq!(
        target.applied.borrow().len(),
        compiles,
        "a plugin parameter edit must not recompile the project"
    );
    assert_eq!(
        cache.instances_created(),
        instances,
        "nor re-instantiate the plugin"
    );
    assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 0.5);
    assert_eq!(value_after_a_block(&plugin, PARAM_POLARITY), 1.0);
    // The model holds the values (undo and the UI mirror see them).
    let params = lock(&state.control).session().project().devices[&device]
        .params
        .clone();
    assert_eq!(params.get(&PARAM_GAIN), Some(&0.5));

    // Undo takes the same path: the plugin goes back to its default.
    lock(&state.control)
        .command(UiCommand::Undo, &target)
        .unwrap();
    lock(&state.control)
        .command(UiCommand::Undo, &target)
        .unwrap();
    assert_eq!(target.applied.borrow().len(), compiles);
    assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 1.0);
    assert_eq!(value_after_a_block(&plugin, PARAM_POLARITY), 0.0);
    assert!(Arc::ptr_eq(&plugin, &cache.get(device.0).unwrap()));

    // Other edits (renaming the device is not one that changes the sound, bypassing it is)
    // still recompile.
    edit(
        &state,
        &target,
        EditCommand::SetDeviceEnabled {
            device,
            enabled: false,
        },
    );
    assert_eq!(target.applied.borrow().len(), compiles + 1);
}

#[test]
fn plugin_state_is_saved_with_the_project_and_restored_on_open() {
    let _serial = serial();
    let cache = fixture_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_gain_track(&state, &target);
    set_param(&state, &target, device, PARAM_GAIN, 0.25);
    set_param(&state, &target, device, PARAM_POLARITY, 1.0);
    let plugin = cache.get(device.0).unwrap();
    assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 0.25);

    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("plugin-song");
    let before = lock(&state.control).snapshot();
    assert!(before.history.dirty);
    state.project_save(Some(&bundle), &target).unwrap();

    // The saved file holds the plugin's state next to the parameters ...
    let saved = ow_model::bundle::load(&dir.path().join("plugin-song.owave")).unwrap();
    let saved_device = &saved.devices[&device];
    assert_eq!(saved_device.params.get(&PARAM_GAIN), Some(&0.25));
    assert_eq!(saved_device.state.len(), 1);
    assert_eq!(saved_device.state[0].format, "clap");
    let bytes = decode_state(&saved_device.state[0].data).expect("base64 state");
    assert_eq!(bytes, plugin.save_state().unwrap());

    // ... and the live model was not touched: no undo entry, the project is simply saved.
    let after = lock(&state.control).snapshot();
    assert_eq!(after.project.devices[&device].state, Vec::new());
    assert_eq!(after.history.can_undo, before.history.can_undo);
    assert_eq!(after.history.undo_label, before.history.undo_label);
    assert!(!after.history.dirty);

    // A new app (a fresh cache, as after a restart) opens it: the plugin comes back with its
    // parameters and its own state.
    let reopened_cache = fixture_cache();
    let reopened = IpcState::with_plugins(reopened_cache.clone());
    let reopened_target = CompilingTarget::default();
    let snapshot = reopened
        .project_open(&dir.path().join("plugin-song.owave"), &reopened_target)
        .unwrap();
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        Some(&0.25)
    );
    let restored = reopened_cache.get(device.0).expect("instantiated on open");
    assert_eq!(restored.param_value(PARAM_GAIN).unwrap(), Some(0.25));
    assert_eq!(restored.param_value(PARAM_POLARITY).unwrap(), Some(1.0));
    assert_eq!(restored.save_state().unwrap(), bytes);

    // Opening another project releases the old project's instances.
    reopened.project_new(&reopened_target).unwrap();
    assert!(reopened_cache.is_empty());
}

#[test]
fn plugin_state_an_export_renders_its_own_instances_and_leaves_the_live_ones() {
    let _serial = serial();
    let cache = fixture_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_gain_track(&state, &target);
    set_param(&state, &target, device, PARAM_GAIN, 0.5);
    let live = cache.get(device.0).unwrap();
    let before = cache.instances_created();

    let dir = tempfile::tempdir().unwrap();
    state.export_wav(&dir.path().join("mix.wav")).unwrap();
    assert!(
        cache.instances_created() > before,
        "the render made its own instance"
    );
    assert_eq!(cache.len(), 1);
    assert!(Arc::ptr_eq(&live, &cache.get(device.0).unwrap()));

    // The compiled plan for the offline render is the same as the engine's: latency included.
    let (project, ctx) = lock(&state.control).offline_snapshot();
    let compiled = compile_project(&project, &ctx, 48_000, MAX_BLOCK).unwrap();
    assert_eq!(
        compiled.plan.output_latency(),
        ow_plugin_fixtures::GAIN_LATENCY
    );
}

/// Calls a test hook a fixture library exports, on the plugin main thread.
#[allow(unsafe_code)]
fn hook(cache: &PluginCache, module: std::path::PathBuf, phase: u32, value: f64) {
    ow_plugin_host::executor::call(cache.executor().as_ref(), move || {
        let file = ow_plugin_fixtures::library_of(&module);
        // SAFETY: the fixture is the library the cache already loaded; the symbol has this
        // signature (see `ow_plugin_fixtures::hooks`).
        unsafe {
            let library = libloading::Library::new(&file).expect("the fixture is loaded");
            let simulate: libloading::Symbol<unsafe extern "C" fn(u32, f64, u32)> = library
                .get(ow_plugin_fixtures::hooks::SIMULATE_EDIT)
                .expect("the fixture exports its test hook");
            simulate(PARAM_GAIN, value, phase);
        }
    })
    .unwrap();
}

/// A gesture made in a plugin's editor reaches the model as `SetDeviceParam` edits inside one
/// transaction: undo reverts the whole gesture at once, and the plugin follows the undo.
fn a_gesture_is_one_undo_step(kind: &str, module: std::path::PathBuf) {
    use ow_plugin_fixtures::hooks::{PHASE_BEGIN, PHASE_CHANGE, PHASE_END};
    let cache = fixture_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_plugin_track(&state, &target, kind);
    let plugin = cache.get(device.0).unwrap();
    let compiles = target.applied.borrow().len();

    // What the app does: the plugin's report goes through a channel, because it comes from a
    // thread that must not wait for the control lock.
    let (sender, receiver) = std::sync::mpsc::channel();
    cache.set_edit_sink(Arc::new(move |device, edit| {
        let _ = sender.send((device, edit));
    }));
    hook(&cache, module.clone(), PHASE_BEGIN, 0.0);
    hook(&cache, module.clone(), PHASE_CHANGE, 0.5);
    hook(&cache, module.clone(), PHASE_CHANGE, 0.75);
    hook(&cache, module, PHASE_END, 0.0);
    // CLAP plugins report from the audio thread: a block and the service pass deliver it.
    value_after_a_block(&plugin, PARAM_GAIN);
    plugin.service();

    let mut open = std::collections::HashSet::new();
    let mut applied = 0;
    while let Ok((device, edit)) = receiver.try_recv() {
        crate::plugins::apply_editor_edit(&state, &target, &cache, device, edit, &mut open);
        applied += 1;
        if applied == 2 {
            // The plugin is already at 0.75; the first change (0.5) is applied to the model
            // only now. It must not travel back to the plugin: not to the processor, not to the
            // controller (which the editor shows).
            assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 0.75);
        }
    }
    assert_eq!(applied, 4, "begin, two changes, end");
    assert!(open.is_empty());
    assert_eq!(
        target.applied.borrow().len(),
        compiles,
        "an editor gesture needs no recompile"
    );
    let snapshot = lock(&state.control).snapshot();
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        Some(&0.75)
    );
    assert!(!snapshot.history.in_transaction);
    assert_eq!(snapshot.history.undo_label.as_deref(), Some("Edit Gain"));
    assert!(snapshot.history.dirty);

    // One undo reverts the whole gesture (the model and the plugin), one redo restores it.
    lock(&state.control)
        .command(UiCommand::Undo, &target)
        .unwrap();
    let snapshot = lock(&state.control).snapshot();
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        None
    );
    assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 1.0);
    lock(&state.control)
        .command(UiCommand::Redo, &target)
        .unwrap();
    assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 0.75);
    assert!(Arc::ptr_eq(&plugin, &cache.get(device.0).unwrap()));
}

#[test]
fn plugin_state_a_clap_editor_gesture_is_one_undo_step() {
    let _serial = serial();
    a_gesture_is_one_undo_step(KIND, ow_plugin_fixtures::gain_path());
}

#[test]
fn plugin_state_a_vst3_editor_gesture_is_one_undo_step() {
    let _serial = serial();
    a_gesture_is_one_undo_step(VST3_KIND, ow_plugin_fixtures::vst3_path());
}

#[test]
fn plugin_state_a_vst3_plugin_is_saved_with_the_project_and_restored_on_open() {
    let _serial = serial();
    let cache = fixture_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_plugin_track(&state, &target, VST3_KIND);
    set_param(&state, &target, device, PARAM_GAIN, 0.25);
    set_param(&state, &target, device, PARAM_POLARITY, 1.0);
    let plugin = cache.get(device.0).unwrap();
    assert_eq!(value_after_a_block(&plugin, PARAM_GAIN), 0.25);

    let dir = tempfile::tempdir().unwrap();
    state
        .project_save(Some(&dir.path().join("vst3-song")), &target)
        .unwrap();
    let saved = ow_model::bundle::load(&dir.path().join("vst3-song.owave")).unwrap();
    let saved_device = &saved.devices[&device];
    assert_eq!(saved_device.params.get(&PARAM_GAIN), Some(&0.25));
    assert_eq!(saved_device.state.len(), 1);
    assert_eq!(saved_device.state[0].format, "vst3");
    let bytes = decode_state(&saved_device.state[0].data).expect("base64 state");
    assert_eq!(bytes, plugin.save_state().unwrap());

    let reopened_cache = fixture_cache();
    let reopened = IpcState::with_plugins(reopened_cache.clone());
    let reopened_target = CompilingTarget::default();
    let snapshot = reopened
        .project_open(&dir.path().join("vst3-song.owave"), &reopened_target)
        .unwrap();
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        Some(&0.25)
    );
    let restored = reopened_cache.get(device.0).expect("instantiated on open");
    assert_eq!(restored.param_value(PARAM_GAIN).unwrap(), Some(0.25));
    assert_eq!(restored.param_value(PARAM_POLARITY).unwrap(), Some(1.0));
    assert_eq!(restored.save_state().unwrap(), bytes);
}

/// A gesture that begins and never ends (the editor is closed in the middle of a drag) is ended
/// by the plugin when its editor closes, so the undo step does not stay open.
fn an_open_gesture_ends_when_the_editor_closes(kind: &str, module: std::path::PathBuf) {
    use ow_plugin_fixtures::hooks::{PHASE_BEGIN, PHASE_CHANGE};
    let cache = fixture_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_plugin_track(&state, &target, kind);
    let plugin = cache.get(device.0).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    cache.set_edit_sink(Arc::new(move |device, edit| {
        let _ = sender.send((device, edit));
    }));
    hook(&cache, module.clone(), PHASE_BEGIN, 0.0);
    hook(&cache, module.clone(), PHASE_CHANGE, 0.5);
    // A second begin of the open gesture is not another one.
    hook(&cache, module.clone(), PHASE_BEGIN, 0.0);
    value_after_a_block(&plugin, PARAM_GAIN);
    plugin.close_editor();

    let mut open = std::collections::HashSet::new();
    while let Ok((device, edit)) = receiver.try_recv() {
        crate::plugins::apply_editor_edit(&state, &target, &cache, device, edit, &mut open);
    }
    assert!(open.is_empty(), "the gesture was ended");
    let snapshot = lock(&state.control).snapshot();
    assert!(!snapshot.history.in_transaction);
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        Some(&0.5)
    );

    // Undo works and takes the whole gesture; a later edit is a step of its own.
    set_param(&state, &target, device, PARAM_GAIN, 1.5);
    lock(&state.control)
        .command(UiCommand::Undo, &target)
        .unwrap();
    let snapshot = lock(&state.control).snapshot();
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        Some(&0.5)
    );
    lock(&state.control)
        .command(UiCommand::Undo, &target)
        .unwrap();
    let snapshot = lock(&state.control).snapshot();
    assert_eq!(
        snapshot.project.devices[&device].params.get(&PARAM_GAIN),
        None
    );
}

#[test]
fn plugin_state_a_clap_gesture_left_open_ends_with_the_editor() {
    let _serial = serial();
    an_open_gesture_ends_when_the_editor_closes(KIND, ow_plugin_fixtures::gain_path());
}

#[test]
fn plugin_state_a_vst3_gesture_left_open_ends_with_the_editor() {
    let _serial = serial();
    an_open_gesture_ends_when_the_editor_closes(VST3_KIND, ow_plugin_fixtures::vst3_path());
}

/// An Audio Unit keeps its kind, its state tag and its parameters over save and reopen.
#[cfg(target_os = "macos")]
#[test]
fn plugin_state_au_device_survives_save_and_reopen() {
    const LOWPASS: &str = "au:aufx:lpas:appl";
    /// `kLowPassParam_CutoffFrequency`, in hertz.
    const CUTOFF: u32 = 0;
    let au_cache = || {
        let cache = PluginCache::new(Arc::new(ThreadExecutor::new()));
        cache.directory().set(
            scan::scan_in_process(std::path::Path::new(LOWPASS)).expect("scan Apple's low-pass"),
        );
        cache
    };
    let cutoff = |plugin: &Arc<dyn HostedPlugin>| plugin.param_value(CUTOFF).unwrap().unwrap();
    let cache = au_cache();
    let state = IpcState::with_plugins(cache.clone());
    let target = CompilingTarget::default();
    let device = add_plugin_track(&state, &target, LOWPASS);
    set_param(&state, &target, device, CUTOFF, 440.0);
    let plugin = cache.get(device.0).expect("the unit was instantiated");
    assert!((cutoff(&plugin) - 440.0).abs() < 0.5);

    let dir = tempfile::tempdir().unwrap();
    state
        .project_save(Some(&dir.path().join("au-song")), &target)
        .unwrap();
    let saved = ow_model::bundle::load(&dir.path().join("au-song.owave")).unwrap();
    let saved_device = &saved.devices[&device];
    assert_eq!(saved_device.kind, LOWPASS);
    assert_eq!(saved_device.params.get(&CUTOFF), Some(&440.0));
    assert_eq!(saved_device.state.len(), 1);
    assert_eq!(saved_device.state[0].format, "au");
    let bytes = decode_state(&saved_device.state[0].data).expect("base64 state");
    assert!(!bytes.is_empty());

    let reopened_cache = au_cache();
    let reopened = IpcState::with_plugins(reopened_cache.clone());
    let reopened_target = CompilingTarget::default();
    let snapshot = reopened
        .project_open(&dir.path().join("au-song.owave"), &reopened_target)
        .unwrap();
    assert_eq!(snapshot.project.devices[&device].kind, LOWPASS);
    assert_eq!(
        snapshot.project.devices[&device].params.get(&CUTOFF),
        Some(&440.0)
    );
    let restored = reopened_cache.get(device.0).expect("instantiated on open");
    assert!((cutoff(&restored) - 440.0).abs() < 0.5);
}
