//! Runs in a window station that is not the interactive one, so the user's clipboard is never read
//! or overwritten. Windows names that station after the logon session and opens it again while
//! anything still holds it, so earlier and concurrent runs share its clipboard.
//! One test per process: the window station is a property of the process.
#![cfg(windows)]

use std::ptr;

use clipboard_win::{get_clipboard_string, set_clipboard_string};
use windows_sys::Win32::Foundation::WAIT_FAILED;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, INFINITE, WaitForSingleObject};

/// `WINSTA_ALL_ACCESS`.
const ALL_ACCESS: u32 = 0x37F;

/// Waits until no other run of this test uses the shared clipboard. Held until the process ends.
fn lock_shared_station() {
    let name: Vec<u16> = "Local\\openwave-clipboard-win-test\0"
        .encode_utf16()
        .collect();
    // SAFETY: `name` is NUL-terminated UTF-16; default security.
    let mutex = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
    assert!(!mutex.is_null(), "{}", std::io::Error::last_os_error());
    // SAFETY: the handle was just created and stays open until the process ends.
    let waited = unsafe { WaitForSingleObject(mutex, INFINITE) };
    assert_ne!(waited, WAIT_FAILED, "{}", std::io::Error::last_os_error());
}

/// Removes what an earlier run left. Only call after leaving the interactive window station.
fn empty_clipboard() {
    // SAFETY: no owner window is passed, and the clipboard is closed again below.
    let opened = unsafe { OpenClipboard(ptr::null_mut()) };
    assert_ne!(opened, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: this thread has the clipboard open.
    let emptied = unsafe { EmptyClipboard() };
    assert_ne!(emptied, 0, "{}", std::io::Error::last_os_error());
    // SAFETY: opened above.
    unsafe { CloseClipboard() };
}

#[test]
fn text_goes_to_the_clipboard_and_back() {
    // SAFETY: an unnamed window station with default security.
    let station = unsafe { CreateWindowStationW(ptr::null(), 0, ALL_ACCESS, ptr::null()) };
    assert!(!station.is_null(), "{}", std::io::Error::last_os_error());
    // SAFETY: the handle was just created and stays open until the process ends.
    let moved = unsafe { SetProcessWindowStation(station) };
    assert_ne!(moved, 0, "{}", std::io::Error::last_os_error());

    lock_shared_station();
    // What an earlier run leaves when the station is opened again.
    set_clipboard_string("left by an earlier run").unwrap();
    empty_clipboard();
    assert!(
        get_clipboard_string().is_err(),
        "an emptied clipboard has no text"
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
