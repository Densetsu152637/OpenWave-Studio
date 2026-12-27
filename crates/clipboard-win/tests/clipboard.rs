//! Runs in a window station of its own, so the user's clipboard is never read or overwritten.
//! One test per process: the window station is a property of the process.
#![cfg(windows)]

use std::ptr;

use clipboard_win::{get_clipboard_string, set_clipboard_string};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};

/// `WINSTA_ALL_ACCESS`.
const ALL_ACCESS: u32 = 0x37F;

#[test]
fn text_goes_to_the_clipboard_and_back() {
    // SAFETY: an unnamed window station with default security.
    let station = unsafe { CreateWindowStationW(ptr::null(), 0, ALL_ACCESS, ptr::null()) };
    assert!(!station.is_null(), "{}", std::io::Error::last_os_error());
    // SAFETY: the handle was just created and stays open until the process ends.
    let moved = unsafe { SetProcessWindowStation(station) };
    assert_ne!(moved, 0, "{}", std::io::Error::last_os_error());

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
