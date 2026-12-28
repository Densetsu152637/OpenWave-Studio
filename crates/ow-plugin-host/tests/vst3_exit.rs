//! A VST3 module's exit point runs when the plugin main thread is done with it. Modules that set
//! up a toolkit in their entry point (the SDK examples with VSTGUI) otherwise take it down from a
//! static destructor while the process ends, which can fail the whole process. A test binary of
//! its own: it counts the calls of one module.

#![cfg(windows)]
#![allow(unsafe_code)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use ow_plugin_fixtures::VST3_GAIN_ID;
use ow_plugin_host::{MainThreadExecutor, ThreadExecutor, executor, vst3};

use common::*;

#[test]
fn the_exit_point_runs_after_the_last_instance_on_the_main_thread() {
    let bundle = ow_plugin_fixtures::vst3_path();
    let library = if bundle.is_file() {
        bundle
    } else {
        std::fs::read_dir(bundle.join("Contents/x86_64-win"))
            .expect("the bundle's binaries")
            .filter_map(|entry| Some(entry.ok()?.path()))
            .find(|path| path.extension().is_some_and(|e| e == "vst3"))
            .expect("the module's library")
    };
    // SAFETY: the fixture module, loaded to read its counter; it stays loaded.
    let library = unsafe { libloading::Library::new(library) }.expect("load the fixture");
    // SAFETY: the fixture exports this function.
    let entries =
        unsafe { library.get::<unsafe extern "C" fn() -> i32>(b"ow_fixture_open_entries\0") }
            .expect("the test hook");
    // SAFETY: the hook only reads an atomic.
    let open = || unsafe { entries() };

    let main = Arc::new(ThreadExecutor::new());
    let cache = cache_on(Arc::clone(&main) as Arc<dyn MainThreadExecutor>);
    let plugin = cache
        .acquire(
            1,
            &format!("vst3:{VST3_GAIN_ID}"),
            &BTreeMap::new(),
            None,
            RATE,
            BLOCK,
        )
        .unwrap();
    assert_eq!(open(), 1);
    // While an instance lives its module keeps running.
    executor::call(main.as_ref(), vst3::exit_modules).unwrap();
    assert_eq!(open(), 1);

    drop(plugin);
    drop(cache);
    drop(main);
    assert_eq!(open(), 0);
}
