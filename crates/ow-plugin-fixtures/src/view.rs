//! The fixture editors' native view: a plain child window (Win32) or subview (AppKit) that fills
//! its parent's client area with a solid colour and draws nothing else.
//!
//! The CLAP and the VST3 fixture share it, so what the host-side tests check (a view attaches to
//! the host's window, follows its size and goes away when removed) is the same for both. On
//! Linux it is an X11 child window on a connection of the view's own, as a plugin's would be.

#![allow(unsafe_code)]

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::Once;

    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos, WNDCLASSW, WS_CHILD, WS_VISIBLE,
    };

    const CLASS: &[u16] = &[
        b'O' as u16,
        b'W' as u16,
        b'F' as u16,
        b'i' as u16,
        b'x' as u16,
        b't' as u16,
        b'u' as u16,
        b'r' as u16,
        b'e' as u16,
        b'V' as u16,
        b'i' as u16,
        b'e' as u16,
        b'w' as u16,
        0,
    ];
    static REGISTER: Once = Once::new();

    pub struct ChildView {
        hwnd: HWND,
    }

    impl ChildView {
        pub fn create(parent: *mut c_void, width: u32, height: u32) -> Option<Self> {
            REGISTER.call_once(|| {
                // SAFETY: plain Win32 calls with valid arguments.
                unsafe {
                    let class = WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(DefWindowProcW),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: GetModuleHandleW(null()),
                        hIcon: null_mut(),
                        hCursor: null_mut(),
                        // A dull blue-grey: "drawing nothing special".
                        hbrBackground: CreateSolidBrush(0x00AA_8866),
                        lpszMenuName: null(),
                        lpszClassName: CLASS.as_ptr(),
                    };
                    RegisterClassW(&class);
                }
            });
            // SAFETY: `parent` is the host's window; the class is registered.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    CLASS.as_ptr(),
                    null(),
                    WS_CHILD | WS_VISIBLE,
                    0,
                    0,
                    i32::try_from(width).unwrap_or(1),
                    i32::try_from(height).unwrap_or(1),
                    parent,
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            };
            (!hwnd.is_null()).then_some(Self { hwnd })
        }

        pub fn set_size(&self, width: u32, height: u32) {
            // SAFETY: a live window.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    0,
                    0,
                    i32::try_from(width).unwrap_or(1),
                    i32::try_from(height).unwrap_or(1),
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        pub fn size(&self) -> (u32, u32) {
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: a live window and a valid out pointer.
            unsafe { GetClientRect(self.hwnd, &mut rect) };
            (
                u32::try_from(rect.right - rect.left).unwrap_or(0),
                u32::try_from(rect.bottom - rect.top).unwrap_or(0),
            )
        }

        /// The parent window the view is a child of (what the host passed).
        pub fn handle(&self) -> *mut c_void {
            self.hwnd
        }
    }

    impl Drop for ChildView {
        fn drop(&mut self) {
            // SAFETY: a live window (the host destroys the parent only after the view is gone).
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;

    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::NSView;
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    pub struct ChildView {
        view: Retained<NSView>,
    }

    impl ChildView {
        pub fn create(parent: *mut c_void, width: u32, height: u32) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            if parent.is_null() {
                return None;
            }
            let rect = NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(f64::from(width), f64::from(height)),
            );
            // SAFETY: `parent` is the host's `NSView`, alive for the call.
            let parent = unsafe { &*(parent as *const NSView) };
            let view = NSView::initWithFrame(mtm.alloc::<NSView>(), rect);
            parent.addSubview(&view);
            Some(Self { view })
        }

        pub fn set_size(&self, width: u32, height: u32) {
            self.view
                .setFrameSize(NSSize::new(f64::from(width), f64::from(height)));
        }

        pub fn size(&self) -> (u32, u32) {
            let size = self.view.frame().size;
            (size.width.max(0.0) as u32, size.height.max(0.0) as u32)
        }

        pub fn handle(&self) -> *mut c_void {
            Retained::as_ptr(&self.view) as *mut c_void
        }
    }

    impl Drop for ChildView {
        fn drop(&mut self) {
            self.view.removeFromSuperview();
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::ffi::c_void;

    use x11rb::COPY_DEPTH_FROM_PARENT;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        ConfigureWindowAux, ConnectionExt as _, CreateWindowAux, MapState, PropMode, Window,
        WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    pub struct ChildView {
        connection: RustConnection,
        window: Window,
    }

    fn clamp(size: u32) -> u16 {
        u16::try_from(size).unwrap_or(u16::MAX).max(1)
    }

    // Each fixture library uses its own part of the view.
    #[cfg_attr(
        any(feature = "runloop", feature = "runloop_vst3", feature = "vst3"),
        allow(dead_code)
    )]
    impl ChildView {
        /// `parent` carries the host's X11 window id.
        pub fn create(parent: *mut c_void, width: u32, height: u32) -> Option<Self> {
            let view = Self::create_unmapped(parent, width, height)?;
            view.connection.map_window(view.window).ok()?;
            view.connection.sync().ok()?;
            Some(view)
        }

        #[cfg_attr(not(feature = "vst3"), allow(dead_code))]
        /// Like [`create`](Self::create), but leaves showing the window to the host, as XEmbed
        /// (VST3's `X11EmbedWindowID`) does: `_XEMBED_INFO` asks to be mapped.
        pub fn create_embedded(parent: *mut c_void, width: u32, height: u32) -> Option<Self> {
            let view = Self::create_unmapped(parent, width, height)?;
            view.set_xembed_info(true)?;
            Some(view)
        }

        #[cfg_attr(not(feature = "vst3"), allow(dead_code))]
        /// Writes `_XEMBED_INFO`: protocol version 0, and whether the view asks to be mapped.
        pub fn set_xembed_info(&self, mapped: bool) -> Option<()> {
            let info = self
                .connection
                .intern_atom(false, b"_XEMBED_INFO")
                .ok()?
                .reply()
                .ok()?
                .atom;
            self.connection
                .change_property32(
                    PropMode::REPLACE,
                    self.window,
                    info,
                    info,
                    &[0, u32::from(mapped)],
                )
                .ok()?;
            self.connection.sync().ok()
        }

        /// Whether the window is on screen.
        #[cfg_attr(not(feature = "vst3"), allow(dead_code))]
        pub fn shown(&self) -> bool {
            self.connection
                .get_window_attributes(self.window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE)
        }

        fn create_unmapped(parent: *mut c_void, width: u32, height: u32) -> Option<Self> {
            let parent = u32::try_from(parent as usize).ok()?;
            let (connection, screen) = x11rb::connect(None).ok()?;
            let root = &connection.setup().roots[screen];
            let (visual, white) = (root.root_visual, root.white_pixel);
            let window = connection.generate_id().ok()?;
            connection
                .create_window(
                    COPY_DEPTH_FROM_PARENT,
                    window,
                    parent,
                    0,
                    0,
                    clamp(width),
                    clamp(height),
                    0,
                    WindowClass::INPUT_OUTPUT,
                    visual,
                    &CreateWindowAux::new().background_pixel(white),
                )
                .ok()?
                .check()
                .ok()?;
            Some(Self { connection, window })
        }

        pub fn set_size(&self, width: u32, height: u32) {
            let _ = self.connection.configure_window(
                self.window,
                &ConfigureWindowAux::new()
                    .width(u32::from(clamp(width)))
                    .height(u32::from(clamp(height))),
            );
            let _ = self.connection.sync();
        }

        pub fn size(&self) -> (u32, u32) {
            self.connection
                .get_geometry(self.window)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map_or((0, 0), |g| (u32::from(g.width), u32::from(g.height)))
        }

        pub fn handle(&self) -> *mut c_void {
            self.window as usize as *mut c_void
        }
    }

    impl Drop for ChildView {
        fn drop(&mut self) {
            let _ = self.connection.destroy_window(self.window);
            let _ = self.connection.sync();
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod platform {
    use std::ffi::c_void;

    pub struct ChildView;

    impl ChildView {
        pub fn create(_parent: *mut c_void, _width: u32, _height: u32) -> Option<Self> {
            None
        }

        pub fn set_size(&self, _width: u32, _height: u32) {}

        pub fn size(&self) -> (u32, u32) {
            (0, 0)
        }

        pub fn handle(&self) -> *mut c_void {
            std::ptr::null_mut()
        }
    }
}

pub use platform::ChildView;

/// The view's size the fixtures start with.
pub const DEFAULT_SIZE: (u32, u32) = (320, 200);
