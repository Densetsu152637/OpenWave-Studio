//! In a window station of its own, which has a clipboard of its own: the user's is not touched.
#![cfg(windows)]

use std::ptr;

use clipboard_win::{get_clipboard_string, set_clipboard_string};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};

const WINSTA_ALL_ACCESS: u32 = 0x37F;

#[test]
fn text_goes_to_the_clipboard_and_back() {
    // SAFETY: an unnamed station with default security. A failure stops the test before it can
    // reach the user's clipboard.
    unsafe {
        let station = CreateWindowStationW(ptr::null(), 0, WINSTA_ALL_ACCESS, ptr::null());
        assert!(!station.is_null(), "no window station");
        assert_ne!(SetProcessWindowStation(station), 0, "station not entered");
    }
    assert!(
        get_clipboard_string().is_err(),
        "a new clipboard holds no text"
    );
    for text in [
        "C:\\Samples\\kick.wav",
        "d\u{e9}j\u{e0} \u{1f3b5}\r\nsecond line",
        "",
    ] {
        set_clipboard_string(text).unwrap();
        assert_eq!(get_clipboard_string().unwrap(), text);
    }
}
