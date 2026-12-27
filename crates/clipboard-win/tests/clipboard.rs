//! Runs in a window station other than the user's, so the user's clipboard is never read or
//! overwritten. One test per process: the window station is a property of the process.
//!
//! The station is not new: without a name `CreateWindowStationW` opens the one named after the
//! logon session when it exists, so it can hold the text of an earlier run, and a run started at
//! the same time uses it too.
#![cfg(windows)]

use std::ptr;

use clipboard_win::{get_clipboard_string, set_clipboard_string};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject};

/// `WINSTA_ALL_ACCESS`.
const ALL_ACCESS: u32 = 0x37F;

/// `WAIT_FAILED`.
const WAIT_FAILED: u32 = u32::MAX;

/// Takes away what an earlier run left.
fn empty_clipboard() {
    // SAFETY: no owner window is passed; the clipboard is closed again below.
    let opened = unsafe { OpenClipboard(ptr::null_mut()) };
    assert_ne!(opened, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: opened above.
    let emptied = unsafe { EmptyClipboard() };
    assert_ne!(emptied, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: opened above.
    unsafe { CloseClipboard() };
}

/// Makes runs of this test take turns, until this process ends.
fn take_turns() {
    let name: Vec<u16> = "Local\\openwave-clipboard-win-test\0"
        .encode_utf16()
        .collect();
    // SAFETY: a NUL-terminated name, default security, no initial owner.
    let mutex = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
    assert!(!mutex.is_null(), "{}", std::io::Error::last_os_error());
    // SAFETY: the handle was just created and stays open until the process ends.
    let waited = unsafe { WaitForSingleObject(mutex, INFINITE) };
    assert_ne!(waited, WAIT_FAILED, "{}", std::io::Error::last_os_error());
}

#[test]
fn text_goes_to_the_clipboard_and_back() {
    // SAFETY: an unnamed window station with default security.
    let station = unsafe { CreateWindowStationW(ptr::null(), 0, ALL_ACCESS, ptr::null()) };
    assert!(!station.is_null(), "{}", std::io::Error::last_os_error());
    // SAFETY: the handle was just created and stays open until the process ends.
    let moved = unsafe { SetProcessWindowStation(station) };
    assert_ne!(moved, 0, "{}", std::io::Error::last_os_error());

    take_turns();

    // What an earlier run leaves on the station.
    set_clipboard_string("left by an earlier run").unwrap();
    empty_clipboard();
    assert!(
        get_clipboard_string().is_err(),
        "a new clipboard has no text"
    );
    for text in [
        "C:\\Samples\\kick.wav",
        "Zither \u{e9} \u{1F941}",
        "",
        "short",
    ] {
        set_clipboard_string(text).unwrap();
        assert_eq!(get_clipboard_string().unwrap(), text);
    }
}
