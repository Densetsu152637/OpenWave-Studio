//! Text on the Windows clipboard: the part of the `clipboard-win` interface that `copypasta`
//! uses. What is read comes from any process, so it is bounded by the size of its allocation.
#![cfg(windows)]

use std::io;
use std::ptr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

const CF_UNICODETEXT: u32 = 13;
const OPEN_ATTEMPTS: u32 = 10;

/// The open clipboard, closed when dropped.
struct Clipboard;

impl Clipboard {
    fn open() -> io::Result<Self> {
        for attempt in 1.. {
            // SAFETY: a null window is allowed; the clipboard is then owned by this task.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                break;
            }
            if attempt == OPEN_ATTEMPTS {
                return Err(io::Error::last_os_error());
            }
            // Another program holds it for a moment.
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Clipboard)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: this value exists only while the clipboard is open.
        unsafe { CloseClipboard() };
    }
}

/// The text on the clipboard.
pub fn get_clipboard_string() -> io::Result<String> {
    let _open = Clipboard::open()?;
    // SAFETY: the clipboard is open. The handle stays owned by the clipboard, and is only read
    // while it is open.
    let memory: HGLOBAL = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if memory.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `memory` is the global memory object of the clipboard's text.
    let (text, bytes) = unsafe { (GlobalLock(memory), GlobalSize(memory)) };
    if text.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the locked object is `bytes` long and global memory is aligned for `u16`.
    let units = unsafe { std::slice::from_raw_parts(text.cast::<u16>(), bytes / 2) };
    // The terminator is the other program's promise: stop at the end of the memory without it.
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let text = String::from_utf16_lossy(&units[..end]);
    // SAFETY: locked above; `units` is not used after this.
    unsafe { GlobalUnlock(memory) };
    Ok(text)
}

/// Replaces what is on the clipboard with `text`.
pub fn set_clipboard_string(text: &str) -> io::Result<()> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let _open = Clipboard::open()?;
    // SAFETY: a plain allocation, freed below unless the clipboard takes it.
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, size_of_val(units.as_slice())) };
    if memory.is_null() {
        return Err(io::Error::last_os_error());
    }
    let free = |error: io::Error| {
        // SAFETY: the clipboard did not take `memory`, so it is still ours.
        unsafe { GlobalFree(memory) };
        Err(error)
    };
    // SAFETY: `memory` was just allocated.
    let target = unsafe { GlobalLock(memory) };
    if target.is_null() {
        return free(io::Error::last_os_error());
    }
    // SAFETY: `target` holds `units.len()` `u16`s, the size allocated above.
    unsafe {
        ptr::copy_nonoverlapping(units.as_ptr(), target.cast::<u16>(), units.len());
        GlobalUnlock(memory);
    }
    // SAFETY: the clipboard is open. It takes ownership of `memory` when this succeeds.
    if unsafe { EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT, memory).is_null() } {
        return free(io::Error::last_os_error());
    }
    Ok(())
}
