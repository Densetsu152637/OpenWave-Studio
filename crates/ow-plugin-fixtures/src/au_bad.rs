//! Audio Unit factories that crash or hang the process that instantiates them, for the scanner
//! tests. The component registry lists them from the bundle's `Info.plist` without running them.

use std::ffi::c_void;

/// Aborts, as a broken component does.
#[unsafe(no_mangle)]
pub extern "C" fn OwFixtureAuCrashFactory(_description: *const c_void) -> *mut c_void {
    std::process::abort()
}

/// Never returns.
#[unsafe(no_mangle)]
pub extern "C" fn OwFixtureAuHangFactory(_description: *const c_void) -> *mut c_void {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}
