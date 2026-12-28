//! Editor windows on Linux: X11 top-level windows (under Wayland they are XWayland's).
//!
//! Each window has its own connection to the X server named by `DISPLAY`. A plugin draws into a
//! child of the window through a connection of its own, so every request that the plugin's side
//! depends on is finished with a round trip before this side goes on.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;

use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection as _;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, PropMode, StackMode, Window as XWindow, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::WindowEvent;

pub(super) struct Window {
    connection: RustConnection,
    window: XWindow,
    delete_window: u32,
    net_wm_name: u32,
    utf8_string: u32,
    resizable: Cell<bool>,
    /// The size this side knows about; a notification of another one is the user's resize.
    size: Cell<(u32, u32)>,
    /// What `poll` still has to hand out.
    pending: RefCell<Vec<WindowEvent>>,
    /// The XEmbed atoms and the children already embedded, each with whether it has been mapped.
    xembed: u32,
    xembed_info: u32,
    embedded: RefCell<Vec<(XWindow, bool)>>,
}

/// The text of an X error, with what was being done.
fn failed(what: &str, error: impl std::fmt::Display) -> String {
    format!("could not {what}: {error}")
}

/// X11 sizes are 16 bit.
fn clamp(size: u32) -> u16 {
    u16::try_from(size).unwrap_or(u16::MAX).max(1)
}

fn atom(connection: &RustConnection, name: &str) -> Result<u32, String> {
    Ok(connection
        .intern_atom(false, name.as_bytes())
        .map_err(|error| failed("look up an X atom", error))?
        .reply()
        .map_err(|error| failed("look up an X atom", error))?
        .atom)
}

impl Window {
    pub(super) fn create(
        title: &str,
        width: u32,
        height: u32,
        resizable: bool,
    ) -> Result<Self, String> {
        let (connection, screen) =
            x11rb::connect(None).map_err(|error| failed("connect to the X server", error))?;
        let protocols = atom(&connection, "WM_PROTOCOLS")?;
        let delete_window = atom(&connection, "WM_DELETE_WINDOW")?;
        let net_wm_name = atom(&connection, "_NET_WM_NAME")?;
        let utf8_string = atom(&connection, "UTF8_STRING")?;
        let xembed = atom(&connection, "_XEMBED")?;
        let xembed_info = atom(&connection, "_XEMBED_INFO")?;
        let root = &connection.setup().roots[screen];
        let (parent, visual, black) = (root.root, root.root_visual, root.black_pixel);
        let what = "create the editor window";
        let window = connection
            .generate_id()
            .map_err(|error| failed(what, error))?;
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
                &CreateWindowAux::new()
                    .background_pixel(black)
                    .event_mask(EventMask::STRUCTURE_NOTIFY),
            )
            .map_err(|error| failed(what, error))?
            .check()
            .map_err(|error| failed(what, error))?;
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                protocols,
                AtomEnum::ATOM,
                &[delete_window],
            )
            .map_err(|error| failed(what, error))?;
        let this = Self {
            connection,
            window,
            delete_window,
            net_wm_name,
            utf8_string,
            resizable: Cell::new(resizable),
            size: Cell::new((width, height)),
            pending: RefCell::new(Vec::new()),
            xembed,
            xembed_info,
            embedded: RefCell::new(Vec::new()),
        };
        this.set_title(title);
        this.apply_hints();
        this.sync();
        Ok(this)
    }

    pub(super) fn native_handle(&self) -> *mut c_void {
        self.window as usize as *mut c_void
    }

    /// A round trip: the server has done every request made so far.
    fn sync(&self) {
        let _ = self.connection.sync();
    }

    /// A window that cannot be resized says so to the window manager.
    fn apply_hints(&self) {
        let mut hints = WmSizeHints::new();
        if !self.resizable.get() {
            let (width, height) = self.size.get();
            let size = (i32::from(clamp(width)), i32::from(clamp(height)));
            hints.min_size = Some(size);
            hints.max_size = Some(size);
        }
        let _ = hints.set_normal_hints(&self.connection, self.window);
    }

    pub(super) fn client_size(&self) -> (u32, u32) {
        self.connection
            .get_geometry(self.window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or(self.size.get(), |g| {
                (u32::from(g.width), u32::from(g.height))
            })
    }

    pub(super) fn set_client_size(&self, width: u32, height: u32) {
        self.size.set((width, height));
        self.apply_hints();
        let _ = self.connection.configure_window(
            self.window,
            &ConfigureWindowAux::new()
                .width(u32::from(clamp(width)))
                .height(u32::from(clamp(height))),
        );
        self.sync();
        // Sizes already queued are older than this one: they are not the user's doing.
        let mut pending = self.pending.borrow_mut();
        self.read_events(&mut pending);
        pending.retain(|event| !matches!(event, WindowEvent::Resized { .. }));
        self.size.set((width, height));
    }

    pub(super) fn set_resizable(&self, resizable: bool) {
        self.resizable.set(resizable);
        self.apply_hints();
        let _ = self.connection.flush();
    }

    pub(super) fn set_title(&self, title: &str) {
        let _ = self.connection.change_property8(
            PropMode::REPLACE,
            self.window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        );
        let _ = self.connection.change_property8(
            PropMode::REPLACE,
            self.window,
            self.net_wm_name,
            self.utf8_string,
            title.as_bytes(),
        );
        let _ = self.connection.flush();
    }

    pub(super) fn show(&self) {
        let _ = self.connection.map_window(self.window);
        let _ = self.connection.configure_window(
            self.window,
            &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
        );
        self.sync();
    }

    /// The flags of `window`'s `_XEMBED_INFO`, when it has one.
    fn xembed_flags(&self, window: XWindow) -> Option<u32> {
        let reply = self
            .connection
            .get_property(false, window, self.xembed_info, AtomEnum::ANY, 0, 2)
            .ok()?
            .reply()
            .ok()?;
        reply.value32()?.nth(1)
    }

    /// Tells every child that asks for XEmbed that it is embedded, and maps the ones that ask to
    /// be shown, also when they ask only on a later call.
    pub(super) fn embed_children(&self) {
        const EMBEDDED_NOTIFY: u32 = 0;
        const MAPPED: u32 = 1;
        let Some(tree) = self
            .connection
            .query_tree(self.window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        else {
            return;
        };
        let mut embedded = self.embedded.borrow_mut();
        embedded.retain(|(child, _)| tree.children.contains(child));
        for child in tree.children {
            let known = embedded.iter().position(|(other, _)| *other == child);
            if known.is_some_and(|index| embedded[index].1) {
                continue;
            }
            let Some(flags) = self.xembed_flags(child) else {
                continue;
            };
            let map = flags & MAPPED != 0;
            if known.is_none() {
                let message = ClientMessageEvent::new(
                    32,
                    child,
                    self.xembed,
                    [0, EMBEDDED_NOTIFY, 0, self.window, 0],
                );
                let _ = self
                    .connection
                    .send_event(false, child, EventMask::NO_EVENT, message);
            }
            if map {
                let _ = self.connection.map_window(child);
            }
            match known {
                Some(index) => embedded[index].1 = map,
                None => embedded.push((child, map)),
            }
            self.sync();
        }
    }

    fn read_events(&self, into: &mut Vec<WindowEvent>) {
        while let Ok(Some(event)) = self.connection.poll_for_event() {
            match event {
                Event::ClientMessage(message)
                    if message.window == self.window
                        && message.format == 32
                        && message.data.as_data32()[0] == self.delete_window =>
                {
                    into.push(WindowEvent::CloseRequested);
                }
                Event::ConfigureNotify(notify) if notify.window == self.window => {
                    let size = (u32::from(notify.width), u32::from(notify.height));
                    if size != self.size.get() {
                        self.size.set(size);
                        into.push(WindowEvent::Resized {
                            width: size.0,
                            height: size.1,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn poll(&self) -> Vec<WindowEvent> {
        let mut pending = self.pending.borrow_mut();
        self.read_events(&mut pending);
        std::mem::take(&mut *pending)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = self.connection.destroy_window(self.window);
        self.sync();
    }
}

/// X events are read per window ([`Window::poll`]); what is left to run is the plugins' run loop,
/// which the executor turns. A test that plays the event loop calls this instead.
pub(super) fn pump_messages() {
    super::run_loop::run_once(None, Some(std::time::Duration::ZERO));
}
