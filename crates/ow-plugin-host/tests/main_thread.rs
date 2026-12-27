//! CLAP `thread-check` as the plugin sees it.

#![allow(unsafe_code)]

mod common;

use ow_plugin_fixtures::hooks::{
    CONTEXT_EXEC, CONTEXT_MAIN, CONTEXT_PROCESS, CONTEXT_WORKER, REQUEST_EXEC, THREAD_REPORT,
    ThreadReport,
};

use common::*;

/// Indices into a context's answers: `is_main_thread * 2 + is_audio_thread`.
const NEITHER: usize = 0;
const AUDIO: usize = 1;
const MAIN: usize = 2;

#[test]
fn the_plugin_sees_its_main_audio_and_worker_threads_as_they_are() {
    let cache = fixture_cache();
    // Creating runs `init` and `activate` on the executor's thread.
    let plugin = cache
        .acquire(1, &gain_kind(), &Default::default(), None, RATE, BLOCK)
        .unwrap();
    let file = ow_plugin_fixtures::library_of(&ow_plugin_fixtures::gain_path());
    // SAFETY: the library the host already loaded.
    let library = unsafe { libloading::Library::new(&file) }.unwrap();
    // SAFETY: the symbols have these signatures.
    let (request, report) = unsafe {
        (
            library
                .get::<unsafe extern "C" fn(u32)>(REQUEST_EXEC)
                .unwrap(),
            library
                .get::<unsafe extern "C" fn(*mut ThreadReport)>(THREAD_REPORT)
                .unwrap(),
        )
    };
    let mut processor = plugin.processor();
    let silence = vec![0.0; BLOCK];
    // SAFETY: as above.
    unsafe { request(32) };
    run(processor.as_mut(), &silence, &silence, &[]);
    // Main-thread calls; reading a value also starts a thread of the plugin's own.
    plugin.param_value(ow_plugin_fixtures::PARAM_GAIN).unwrap();
    plugin.save_state().unwrap();

    let mut seen = ThreadReport::default();
    // SAFETY: a valid out pointer.
    unsafe { report(&mut seen) };
    for (context, expected) in [
        (CONTEXT_MAIN, MAIN),
        (CONTEXT_PROCESS, AUDIO),
        (CONTEXT_EXEC, AUDIO),
        (CONTEXT_WORKER, NEITHER),
    ] {
        let answers = seen.seen[context];
        assert!(answers[expected] > 0, "context {context}: {answers:?}");
        assert_eq!(
            answers.iter().sum::<u32>(),
            answers[expected],
            "context {context}: {answers:?}"
        );
    }
    assert_eq!(seen.seen[CONTEXT_EXEC][AUDIO], 32);
}
