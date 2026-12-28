//! Clipboard text on Windows, as far as `copypasta` uses `clipboard-win` (see Cargo.toml).
//! Empty on other platforms.
#![cfg(windows)]

use std::io::{Error, Result};
use std::ptr;
use std::thread::sleep;
use std::time::Duration;

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

/// The standard clipboard format of NUL-terminated UTF-16 text.
const CF_UNICODETEXT: u32 = 13;

/// The open clipboard; closed on drop.
struct Clipboard;

impl Clipboard {
    /// Another program may hold the clipboard for a moment, so a refusal is retried.
    fn open() -> Result<Self> {
        let mut retries = 10;
        loop {
            // SAFETY: no owner window is passed.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
            if retries == 0 {
                return Err(Error::last_os_error());
            }
            retries -= 1;
            sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: this value exists only while this thread has the clipboard open.
        unsafe { CloseClipboard() };
    }
}

/// The text on the clipboard, up to its first NUL.
pub fn get_clipboard_string() -> Result<String> {
    let _open = Clipboard::open()?;
    // SAFETY: the clipboard is open. The handle stays the clipboard's; it is not freed here.
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if handle.is_null() {
        return Err(Error::last_os_error());
    }
    // SAFETY: `handle` is the clipboard's global memory object.
    let data = unsafe { GlobalLock(handle) }.cast::<u16>();
    if data.is_null() {
        return Err(Error::last_os_error());
    }
    // SAFETY: as above. Another program wrote the data, so the size of the object bounds the
    // read, not the terminating NUL it should have.
    let units = unsafe { std::slice::from_raw_parts(data, GlobalSize(handle) / 2) };
    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let text = String::from_utf16_lossy(&units[..len]);
    // SAFETY: locked above; `units` is not used after this.
    unsafe { GlobalUnlock(handle) };
    Ok(text)
}

/// Replaces the clipboard's content with `text`.
pub fn set_clipboard_string(text: &str) -> Result<()> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let _open = Clipboard::open()?;
    // SAFETY: allocates a new movable object of the text's size.
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, size_of_val(units.as_slice())) };
    if handle.is_null() {
        return Err(Error::last_os_error());
    }
    let fill = || -> Result<()> {
        // SAFETY: `handle` was just allocated.
        let data = unsafe { GlobalLock(handle) }.cast::<u16>();
        if data.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: the object holds `units.len()` units and nothing else refers to it.
        unsafe {
            ptr::copy_nonoverlapping(units.as_ptr(), data, units.len());
            GlobalUnlock(handle);
        }
        // SAFETY: the clipboard is open. On success the system owns `handle`.
        if unsafe { EmptyClipboard() } == 0
            || unsafe { SetClipboardData(CF_UNICODETEXT, handle) }.is_null()
        {
            return Err(Error::last_os_error());
        }
        Ok(())
    };
    fill().inspect_err(|_| {
        // SAFETY: the system did not take the object, so it is still ours.
        unsafe { GlobalFree(handle) };
    })
}
