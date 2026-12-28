//! Fixture plugins for OpenWave Studio's plugin-hosting tests.
//!
//! This crate is built twice by its own `build.rs`, as two shared libraries (see there): the
//! `gain` fixture (a gain effect that reports a fixed latency, plus a tiny instrument) and the
//! `crash` fixture, which aborts or hangs as soon as a host instantiates it, to prove that the
//! scanner survives a bad plugin. The results are written as plugin bundles to
//! `target/plugin-fixtures/` (release builds) or `target/plugin-fixtures-debug/` (any other
//! profile); `cargo build -p ow-plugin-fixtures --release` is the documented way to produce them.
//!
//! The crate itself (what other crates depend on) is a plain library of constants and paths: it
//! tells tests where the bundles are and what is in them. Depending on it (for example as a
//! dev-dependency) also builds the bundles, so a fresh checkout needs no extra step.
//!
//! The VST3 fixture is a third library (feature `vst3`), written directly against the `vst3` crate
//! like a third party would: a gain effect with its own controller class (parameters, state,
//! latency and an editor view) and a single-component tone instrument (notes, a level parameter).
//! Both editors draw a plain native child view, and the libraries export a few `ow_fixture_*`
//! functions the host tests call to act as the plugin's user (see [`hooks`]).

use std::path::PathBuf;

#[cfg(all(feature = "au-bad", target_os = "macos"))]
mod au_bad;
#[cfg(target_os = "macos")]
pub mod au_unit;
#[cfg(feature = "crash")]
mod crash;
#[cfg(feature = "gain")]
mod gain;
#[cfg(all(feature = "runloop", target_os = "linux"))]
mod runloop;
#[cfg(all(feature = "runloop_vst3", target_os = "linux"))]
mod runloop_vst3;
#[cfg(any(
    feature = "gain",
    feature = "vst3",
    feature = "runloop",
    feature = "runloop_vst3"
))]
mod view;
#[cfg(feature = "vst3")]
mod vst3_gain;

/// The folder the bundles of this build profile were written to.
pub const BUNDLE_DIR: &str = env!("OW_FIXTURE_DIR");

/// File name of the CLAP bundle holding the gain effect and the tone instrument.
pub const GAIN_FILE: &str = "ow-fixture-gain.clap";
/// File name of the CLAP bundle whose plugin crashes (or hangs) when it is instantiated.
pub const CRASH_FILE: &str = "ow-fixture-crash.clap";
/// File name of the VST3 module (a bundle folder on macOS and Linux) holding the gain effect and
/// the tone instrument.
pub const VST3_FILE: &str = "ow-fixture-gain.vst3";

/// Class id of the VST3 gain effect (the `<id>` of its `vst3:<id>` kind): four 8-digit words.
pub const VST3_GAIN_ID: &str = "4F574658565354334741494E50524F43";
/// Class id of the VST3 gain effect's controller class.
pub const VST3_GAIN_CONTROLLER_ID: &str = "4F574658565354334741494E43544C52";
/// Class id of the VST3 tone instrument (one class: component and controller in one object).
pub const VST3_TONE_ID: &str = "4F57465856535433544F4E4550524F43";

/// File name of the CLAP bundle of the run-loop plugin (Linux only, in [`runloop_dir`]).
pub const RUNLOOP_FILE: &str = "ow-fixture-runloop.clap";
/// Plugin id of the run-loop plugin.
pub const RUNLOOP_ID: &str = "com.openwave.fixture.runloop";
/// The period of the run-loop plugin's timer, in milliseconds.
pub const RUNLOOP_PERIOD_MS: u32 = 10;

/// File name of the VST3 module of the run-loop plugin (a bundle folder; Linux only, in
/// [`runloop_dir`]).
pub const RUNLOOP_VST3_FILE: &str = "ow-fixture-runloop.vst3";
/// Class id of the VST3 run-loop plugin.
pub const VST3_RUNLOOP_ID: &str = "4F574658565354334C4F4F5050524F43";

/// Plugin id of the gain effect.
pub const GAIN_ID: &str = "com.openwave.fixture.gain";
/// Plugin id of the tone instrument.
pub const TONE_ID: &str = "com.openwave.fixture.tone";
/// Plugin id of the crashing plugin.
pub const CRASH_ID: &str = "com.openwave.fixture.crash";

/// Latency the gain effect reports and applies, in frames.
pub const GAIN_LATENCY: u32 = 64;

/// The gain fixtures refuse their first activation at this sample rate, per instance, so a test
/// can see that a host retries a failed activation.
pub const REFUSED_ONCE_RATE: u32 = 12_345;
/// Parameter id of the gain effect's gain (0 to 2, default 1).
pub const PARAM_GAIN: u32 = 1;
/// Parameter id of the gain effect's polarity (an enumeration: 0 normal, 1 inverted).
pub const PARAM_POLARITY: u32 = 2;
/// Parameter id of the tone instrument's level (0 to 1, default 0.5).
pub const PARAM_LEVEL: u32 = 1;

/// Environment variable read by the gain fixtures: the latency they report, in frames, instead of
/// [`GAIN_LATENCY`] (they still delay by `GAIN_LATENCY`). A host must not trust it: tests set it
/// to `u32::MAX`.
pub const LATENCY_ENV: &str = "OW_FIXTURE_LATENCY";

/// The latency a gain fixture reports: [`LATENCY_ENV`] when set, else [`GAIN_LATENCY`].
pub fn reported_latency() -> u32 {
    std::env::var(LATENCY_ENV)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(GAIN_LATENCY)
}

/// Environment variable read by the CLAP gain fixture: when set, instantiating it starts a helper
/// process that inherits standard output and outlives the plugin (see [`spawn_orphan`]), as some
/// vendors' helper programs do, while the plugin itself works normally.
pub const ORPHAN_ENV: &str = "OW_FIXTURE_ORPHAN";

/// Starts a helper process that holds this process's standard output for about 20 seconds.
pub fn spawn_orphan() {
    let helper = if cfg!(windows) {
        std::process::Command::new("ping")
            .args(["-n", "20", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .spawn()
    } else {
        std::process::Command::new("sleep")
            .arg("20")
            .stdin(std::process::Stdio::null())
            .spawn()
    };
    drop(helper);
}

/// Environment variable read by the crash fixture: `hang` makes it sleep forever instead of
/// aborting; `orphan` first starts a helper process that inherits the scanner's output pipe and
/// outlives the plugin (about 20 seconds), then aborts.
pub const CRASH_MODE_ENV: &str = "OW_FIXTURE_CRASH_MODE";

/// Names of the functions every fixture library exports for the host tests, which stand in for
/// what a plugin's user does in its editor (they run in the library's own process, on whichever
/// thread calls them; VST3 and CLAP editors are only ever touched from the plugin main thread, so
/// the tests call them there):
///
/// * `ow_fixture_simulate_edit(param: u32, value: f64, phase: u32)`: the user's gesture on a
///   parameter in the open editor. `phase` 0 takes hold of the control, 1 changes it to the plain
///   `value`, 2 lets go.
/// * `ow_fixture_request_resize(width: u32, height: u32) -> u32`: the editor asks its host for a
///   new size; 1 when the host accepted.
/// * `ow_fixture_editor_state(out: *mut EditorState)`: whether the editor's view is attached and
///   how big it is.
pub mod hooks {
    /// Name of `ow_fixture_runloop_report(out: *mut RunLoopReport)`: what the run-loop plugin's
    /// callbacks saw.
    pub const RUNLOOP_REPORT: &[u8] = b"ow_fixture_runloop_report\0";
    /// Name of `ow_fixture_runloop_write()`: writes one byte into the pipe the plugin watches.
    pub const RUNLOOP_WRITE: &[u8] = b"ow_fixture_runloop_write\0";
    /// Name of `ow_fixture_runloop_reset()`: zeroes the report's counts.
    pub const RUNLOOP_RESET: &[u8] = b"ow_fixture_runloop_reset\0";

    /// What `ow_fixture_runloop_report` fills in.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct RunLoopReport {
        /// Timer callbacks.
        pub timers: u32,
        /// Descriptor callbacks.
        pub fds: u32,
        /// Bytes the descriptor callbacks read from the pipe.
        pub fd_bytes: u32,
        /// Gui callbacks.
        pub gui: u32,
        /// Callbacks of any of these kinds in which the host's `is_main_thread` was not true.
        pub off_main: u32,
    }

    /// Name of the simulated-gesture function.
    pub const SIMULATE_EDIT: &[u8] = b"ow_fixture_simulate_edit\0";
    /// Name of the resize-request function.
    pub const REQUEST_RESIZE: &[u8] = b"ow_fixture_request_resize\0";
    /// Name of the CLAP gain fixture's thread-pool request: `ow_fixture_request_exec(tasks: u32)`
    /// makes the next `process` call ask the host to run `tasks` tasks (at most [`MAX_TASKS`]).
    pub const REQUEST_EXEC: &[u8] = b"ow_fixture_request_exec\0";
    /// Name of `ow_fixture_exec_report(out: *mut ExecReport)`: what became of that request.
    pub const EXEC_REPORT: &[u8] = b"ow_fixture_exec_report\0";
    /// Name of `ow_fixture_thread_report(out: *mut ThreadReport)`: the host's answers to
    /// `thread-check` the CLAP gain fixture saw.
    pub const THREAD_REPORT: &[u8] = b"ow_fixture_thread_report\0";

    /// Most tasks a requested execution counts.
    pub const MAX_TASKS: usize = 64;

    /// What `ow_fixture_exec_report` fills in.
    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    pub struct ExecReport {
        /// 1 when the host accepted the request, 2 when it refused, 0 before any.
        pub accepted: u32,
        /// Tasks that had finished when the request returned, inside `process`.
        pub done_at_return: u32,
        /// Tasks that ran on another thread than the one that asked.
        pub on_other_threads: u32,
        /// How often each task index ran.
        pub calls: [u32; MAX_TASKS],
    }

    impl Default for ExecReport {
        fn default() -> Self {
            Self {
                accepted: 0,
                done_at_return: 0,
                on_other_threads: 0,
                calls: [0; MAX_TASKS],
            }
        }
    }

    /// Where the fixture asked the host which thread it was on: a main-thread call.
    pub const CONTEXT_MAIN: usize = 0;
    /// Inside `process`.
    pub const CONTEXT_PROCESS: usize = 1;
    /// Inside `clap_plugin_thread_pool.exec`.
    pub const CONTEXT_EXEC: usize = 2;
    /// On a thread of the plugin's own.
    pub const CONTEXT_WORKER: usize = 3;

    /// What `ow_fixture_thread_report` fills in: `seen[context][main * 2 + audio]` counts the
    /// calls of that context in which the host answered `is_main_thread` = `main` and
    /// `is_audio_thread` = `audio`.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    pub struct ThreadReport {
        /// Counts by context and answer.
        pub seen: [[u32; 4]; 4],
    }

    /// Name of `ow_fixture_xembed_mapped(mapped: u32)` (the VST3 gain fixture, Linux only):
    /// whether its views ask XEmbed to map them; an attached view's flags change with it.
    pub const XEMBED_MAPPED: &[u8] = b"ow_fixture_xembed_mapped\0";
    /// Name of the editor-state function.
    pub const EDITOR_STATE: &[u8] = b"ow_fixture_editor_state\0";
    /// Gesture phase: take hold of the control.
    pub const PHASE_BEGIN: u32 = 0;
    /// Gesture phase: change the value.
    pub const PHASE_CHANGE: u32 = 1;
    /// Gesture phase: let go.
    pub const PHASE_END: u32 = 2;

    /// What `ow_fixture_editor_state` fills in.
    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct EditorState {
        /// 1 while the editor's view is attached to a host window.
        pub attached: u32,
        /// Width of the view in pixels.
        pub width: u32,
        /// Height of the view in pixels.
        pub height: u32,
    }
}

/// Plugin id of the in-process AUv3 fixture (`au_unit`, macOS).
pub const AU_FIXTURE_ID: &str = "aufx:owlt:OwFx";
/// Frames by which the AUv3 fixture delays its output, as it reports.
pub const AU_LATENCY: u32 = 64;
/// Parameter id of the AUv3 fixture's gain (0 to 2, default 1).
pub const AU_PARAM_GAIN: u32 = 1;
/// Parameter id of the AUv3 fixture's polarity (0 normal, 1 inverted).
pub const AU_PARAM_POLARITY: u32 = 2;

/// Plugin id of the component that aborts when it is instantiated.
pub const AU_CRASH_ID: &str = "aufx:owcr:OwFx";
/// Plugin id of the component that never finishes instantiating.
pub const AU_HANG_ID: &str = "aufx:owhg:OwFx";
/// File name of the component bundle holding the two bad units (macOS only).
pub const AU_BAD_FILE: &str = "ow-fixture-bad.component";

/// The component bundle with the crashing and the hanging unit: beside [`bundle_dir`], not in it.
/// A test installs it in the user's Components folder, where the registry looks.
pub fn au_bad_path() -> PathBuf {
    PathBuf::from(format!("{BUNDLE_DIR}-au")).join(AU_BAD_FILE)
}

/// Where the bundles live.
pub fn bundle_dir() -> PathBuf {
    PathBuf::from(BUNDLE_DIR)
}

/// Path of the gain and tone bundle (the file, or the `.clap` folder on macOS).
pub fn gain_path() -> PathBuf {
    bundle_dir().join(GAIN_FILE)
}

/// Path of the crashing bundle.
pub fn crash_path() -> PathBuf {
    bundle_dir().join(CRASH_FILE)
}

/// Path of the VST3 module (the file, or the `.vst3` folder on macOS and Linux).
pub fn vst3_path() -> PathBuf {
    bundle_dir().join(VST3_FILE)
}

/// The folder of the run-loop bundle: beside [`bundle_dir`], not in it.
pub fn runloop_dir() -> PathBuf {
    PathBuf::from(format!("{BUNDLE_DIR}-runloop"))
}

/// Path of the run-loop bundle (built on Linux only).
pub fn runloop_path() -> PathBuf {
    runloop_dir().join(RUNLOOP_FILE)
}

/// Path of the VST3 run-loop module (built on Linux only).
pub fn runloop_vst3_path() -> PathBuf {
    runloop_dir().join(RUNLOOP_VST3_FILE)
}

/// The shared library inside a fixture module, for tests that call its exported hooks: the file
/// itself for a plain library, the binary inside the bundle otherwise.
pub fn library_of(module: &std::path::Path) -> PathBuf {
    if module.is_file() {
        return module.to_path_buf();
    }
    let folder = if cfg!(target_os = "macos") {
        "MacOS"
    } else if cfg!(windows) {
        "x86_64-win"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-linux"
    } else {
        "x86_64-linux"
    };
    let dir = module.join("Contents").join(folder);
    std::fs::read_dir(&dir)
        .ok()
        .and_then(|entries| {
            let mut files: Vec<PathBuf> = entries
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.is_file())
                .collect();
            files.sort();
            files.into_iter().next()
        })
        .unwrap_or_else(|| dir.join("missing"))
}
