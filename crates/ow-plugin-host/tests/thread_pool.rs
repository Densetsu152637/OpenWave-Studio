//! CLAP `thread-pool`: a plugin that asks the host to run tasks from `process` gets each one
//! once before the call returns, and the host allocates nothing doing it.

#![allow(unsafe_code)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ow_plugin_fixtures::hooks::{EXEC_REPORT, ExecReport, MAX_TASKS, REQUEST_EXEC};

use common::*;

/// Counts this binary's allocations while `COUNTING`. The fixture library has its own
/// allocator, so only the host's are seen.
struct Counting;

static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::SeqCst) {
            ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
        }
        // SAFETY: the caller's contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn every_requested_task_runs_once_before_the_call_returns_without_allocating() {
    let cache = fixture_cache();
    let plugin = cache
        .acquire(1, &gain_kind(), &Default::default(), None, RATE, BLOCK)
        .unwrap();
    let mut processor = plugin.processor();
    let silence = vec![0.0; BLOCK];
    run(processor.as_mut(), &silence, &silence, &[]);

    let file = ow_plugin_fixtures::library_of(&ow_plugin_fixtures::gain_path());
    // SAFETY: the library the host already loaded; the symbols have these signatures.
    let library = unsafe { libloading::Library::new(&file) }.unwrap();
    // SAFETY: as above.
    let (request, report) = unsafe {
        (
            library
                .get::<unsafe extern "C" fn(u32)>(REQUEST_EXEC)
                .unwrap(),
            library
                .get::<unsafe extern "C" fn(*mut ExecReport)>(EXEC_REPORT)
                .unwrap(),
        )
    };

    let mut left = silence.clone();
    let mut right = silence.clone();
    // One uncounted request first, so the workers have started.
    // SAFETY: as above.
    unsafe { request(MAX_TASKS as u32) };
    processor.process(&mut [&mut left, &mut right], &[]);
    for tasks in [MAX_TASKS, 1, 3] {
        // SAFETY: as above.
        unsafe { request(tasks as u32) };
        COUNTING.store(true, Ordering::SeqCst);
        processor.process(&mut [&mut left, &mut right], &[]);
        COUNTING.store(false, Ordering::SeqCst);
        let mut seen = ExecReport::default();
        // SAFETY: a valid out pointer.
        unsafe { report(&mut seen) };
        assert_eq!(seen.accepted, 1, "the host took the request");
        assert_eq!(seen.done_at_return as usize, tasks);
        for (index, calls) in seen.calls.iter().enumerate() {
            assert_eq!(*calls, u32::from(index < tasks), "task {index} of {tasks}");
        }
        if tasks == MAX_TASKS && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1) {
            assert!(seen.on_other_threads > 0, "workers took a share");
        }
    }
    assert_eq!(ALLOCATIONS.load(Ordering::SeqCst), 0);
}
