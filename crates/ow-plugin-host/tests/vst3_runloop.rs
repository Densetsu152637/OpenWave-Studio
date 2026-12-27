//! `Linux::IRunLoop` as a VST3 plugin sees it: a timer and a descriptor registered through the
//! editor's `IPlugFrame`, served on the plugin main thread and ended with the editor. Linux only;
//! needs an X server (CI runs it under Xvfb) and fails without one.

#![cfg(target_os = "linux")]
#![allow(unsafe_code)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ow_plugin_fixtures::hooks::{self, RunLoopReport};
use ow_plugin_host::{PluginCache, ThreadExecutor};

use common::*;

struct Fixture {
    library: libloading::Library,
}

impl Fixture {
    fn open() -> Self {
        let file = ow_plugin_fixtures::library_of(&ow_plugin_fixtures::runloop_vst3_path());
        // SAFETY: the fixture's initialisation code is the same that already ran in the host.
        let library = unsafe { libloading::Library::new(&file) }
            .unwrap_or_else(|e| panic!("load {}: {e}", file.display()));
        Self { library }
    }

    fn report(&self) -> RunLoopReport {
        let mut report = RunLoopReport::default();
        // SAFETY: the symbol has this signature (see `ow_plugin_fixtures::hooks`).
        unsafe {
            let hook: libloading::Symbol<unsafe extern "C" fn(*mut RunLoopReport)> =
                self.library.get(hooks::RUNLOOP_REPORT).unwrap();
            hook(&mut report);
        }
        report
    }

    fn call(&self, name: &[u8]) {
        // SAFETY: `RUNLOOP_WRITE` and `RUNLOOP_RESET` take and return nothing.
        unsafe {
            let hook: libloading::Symbol<unsafe extern "C" fn()> = self.library.get(name).unwrap();
            hook();
        }
    }
}

#[test]
fn the_editor_gets_its_timer_and_descriptor_callbacks_on_the_main_thread() {
    let cache = PluginCache::new(Arc::new(ThreadExecutor::new()));
    let report = scanner().scan(&[ow_plugin_fixtures::runloop_vst3_path()], false);
    assert!(report.failures().is_empty(), "{:?}", report.files);
    cache.directory().set(report.plugins());
    let kind = format!("vst3:{}", ow_plugin_fixtures::VST3_RUNLOOP_ID);
    let plugin = cache
        .acquire(1, &kind, &BTreeMap::new(), None, RATE, BLOCK)
        .unwrap();
    let fixture = Fixture::open();

    plugin.open_editor().unwrap();
    let opened = fixture.report();
    assert!(opened.gui > 0);
    assert_eq!(opened.off_main, 0, "a view call ran off the main thread");

    fixture.call(hooks::RUNLOOP_RESET);
    thread::sleep(Duration::from_millis(100));
    let ticked = fixture.report();
    assert!(ticked.timers >= 9, "{ticked:?}");
    assert_eq!(ticked.fds, 0, "nothing was written yet");

    fixture.call(hooks::RUNLOOP_WRITE);
    let deadline = Instant::now() + Duration::from_secs(2);
    while fixture.report().fd_bytes == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    let read = fixture.report();
    assert_eq!((read.fds, read.fd_bytes), (1, 1), "{read:?}");
    assert_eq!(
        read.off_main, 0,
        "a callback ran off the main thread, or an unregistered timer fired"
    );

    // Closing the editor ends the callbacks, also of the timer the plugin left registered.
    plugin.close_editor();
    fixture.call(hooks::RUNLOOP_RESET);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(fixture.report(), RunLoopReport::default());

    // So does releasing the instance with its editor open.
    plugin.open_editor().unwrap();
    cache.clear();
    fixture.call(hooks::RUNLOOP_RESET);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(fixture.report(), RunLoopReport::default());
}
