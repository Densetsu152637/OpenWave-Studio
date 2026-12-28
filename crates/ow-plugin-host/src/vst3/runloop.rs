//! VST3 `Linux::IRunLoop` on the plugin main thread's run loop ([`crate::editor::run_loop`]).
//!
//! A view asks its `IPlugFrame` for this interface and registers event handlers for file
//! descriptors (usually its X11 connection) and timers. One [`RunLoop`] belongs to one editor:
//! closing it removes what that editor registered, also what the plugin forgot.
//!
//! Several editors of one plugin module may watch the same descriptor (toolkits share their
//! connection between instances), while the host loop watches a descriptor once, so the handlers
//! of a descriptor are kept here and called one after the other.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::thread::{self, ThreadId};
use std::time::Duration;

use vst3::Steinberg::Linux::{
    FileDescriptor, IEventHandler, IEventHandlerTrait, ITimerHandler, ITimerHandlerTrait,
    TimerInterval,
};
use vst3::Steinberg::{kInvalidArgument, kResultFalse, kResultOk, tresult};
use vst3::{ComPtr, ComRef};

use crate::editor::run_loop::{self, Events, OwnerKey};

/// One registration of a handler for a descriptor.
struct Watcher {
    editor: OwnerKey,
    handler: ComPtr<IEventHandler>,
}

/// The descriptors VST3 editors watch on this thread.
struct Hub {
    /// Under whom the descriptors are watched in the host loop.
    owner: run_loop::Owner,
    fds: RefCell<BTreeMap<FileDescriptor, Vec<Rc<Watcher>>>>,
}

thread_local! {
    static HUB: Hub = Hub {
        owner: run_loop::Owner::new(),
        fds: RefCell::new(BTreeMap::new()),
    };
}

/// Calls every handler of `fd`.
fn ready(fd: FileDescriptor) {
    // Not borrowed during the calls: a handler may register and unregister.
    let watchers = HUB.with(|hub| hub.fds.borrow().get(&fd).cloned().unwrap_or_default());
    for watcher in watchers {
        let still = HUB.with(|hub| {
            hub.fds
                .borrow()
                .get(&fd)
                .is_some_and(|now| now.iter().any(|w| Rc::ptr_eq(w, &watcher)))
        });
        if still {
            // SAFETY: the registration holds a reference to the handler.
            unsafe { watcher.handler.onFDIsSet(fd) };
        }
    }
}

/// Removes the registrations `gone` selects; answers how many there were.
fn remove_watchers(gone: impl Fn(&Watcher) -> bool) -> usize {
    let mut removed = Vec::new();
    HUB.with(|hub| {
        let mut unwatched = Vec::new();
        for (fd, watchers) in hub.fds.borrow_mut().iter_mut() {
            removed.extend(watchers.extract_if(.., |w| gone(w)));
            if watchers.is_empty() {
                unwatched.push(*fd);
            }
        }
        for fd in unwatched {
            hub.fds.borrow_mut().remove(&fd);
            run_loop::remove_fd(hub.owner.key(), fd);
        }
    });
    // Dropped here, with nothing borrowed: releasing a handler may run plugin code.
    removed.len()
}

/// The run loop one editor sees.
pub(super) struct RunLoop {
    owner: run_loop::Owner,
    /// The plugin main thread. A registration from another thread would never be served.
    thread: ThreadId,
    closed: Cell<bool>,
    /// The handler (by address) of each timer.
    timers: RefCell<Vec<(usize, u32)>>,
}

impl RunLoop {
    pub(super) fn new() -> Self {
        Self {
            owner: run_loop::Owner::new(),
            thread: thread::current().id(),
            closed: Cell::new(false),
            timers: RefCell::new(Vec::new()),
        }
    }

    fn refused(&self) -> bool {
        self.closed.get() || thread::current().id() != self.thread
    }

    /// # Safety
    /// `handler` must be null or a live `IEventHandler`.
    pub(super) unsafe fn register_event_handler(
        &self,
        handler: *mut IEventHandler,
        fd: FileDescriptor,
    ) -> tresult {
        // SAFETY: the caller's contract.
        let Some(handler) = (unsafe { ComRef::from_raw(handler) }) else {
            return kInvalidArgument;
        };
        if fd < 0 {
            return kInvalidArgument;
        }
        if self.refused() {
            return kResultFalse;
        }
        let watcher = Rc::new(Watcher {
            editor: self.owner.key(),
            handler: handler.to_com_ptr(),
        });
        let mut stale = None;
        let result = HUB.with(|hub| {
            let interest = Events {
                read: true,
                ..Events::default()
            };
            // Ask the loop, not the hub's own list: it drops a descriptor that was closed
            // while still registered, and the number can come back as another connection.
            if !run_loop::modify_fd(hub.owner.key(), fd, interest) {
                let on_ready = Rc::new(|fd, _| ready(fd));
                if !run_loop::add_fd(hub.owner.key(), fd, interest, on_ready) {
                    return kResultFalse;
                }
                // Handlers listed for this number watched the closed descriptor.
                stale = hub.fds.borrow_mut().remove(&fd);
            }
            hub.fds.borrow_mut().entry(fd).or_default().push(watcher);
            kResultOk
        });
        // Dropped here, with nothing borrowed: releasing a handler may run plugin code.
        drop(stale);
        result
    }

    pub(super) fn unregister_event_handler(&self, handler: *mut IEventHandler) -> tresult {
        if handler.is_null() || thread::current().id() != self.thread {
            return kInvalidArgument;
        }
        let editor = self.owner.key();
        match remove_watchers(|w| w.editor == editor && w.handler.as_ptr() == handler) {
            0 => kResultFalse,
            _ => kResultOk,
        }
    }

    /// # Safety
    /// `handler` must be null or a live `ITimerHandler`.
    pub(super) unsafe fn register_timer(
        &self,
        handler: *mut ITimerHandler,
        milliseconds: TimerInterval,
    ) -> tresult {
        let address = handler as usize;
        // SAFETY: the caller's contract.
        let Some(handler) = (unsafe { ComRef::from_raw(handler) }) else {
            return kInvalidArgument;
        };
        if self.refused() {
            return kResultFalse;
        }
        let handler = handler.to_com_ptr();
        let id = run_loop::add_timer(
            self.owner.key(),
            Duration::from_millis(milliseconds),
            // SAFETY: the closure holds a reference to the handler.
            Rc::new(move |_| unsafe { handler.onTimer() }),
        );
        self.timers.borrow_mut().push((address, id));
        kResultOk
    }

    pub(super) fn unregister_timer(&self, handler: *mut ITimerHandler) -> tresult {
        if handler.is_null() || thread::current().id() != self.thread {
            return kInvalidArgument;
        }
        let ids: Vec<u32> = self
            .timers
            .borrow_mut()
            .extract_if(.., |(address, _)| *address == handler as usize)
            .map(|(_, id)| id)
            .collect();
        for id in &ids {
            run_loop::remove_timer(self.owner.key(), *id);
        }
        if ids.is_empty() {
            kResultFalse
        } else {
            kResultOk
        }
    }

    /// Ends the editor's registrations; later ones are refused.
    pub(super) fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        let editor = self.owner.key();
        remove_watchers(|w| w.editor == editor);
        let timers = std::mem::take(&mut *self.timers.borrow_mut());
        for (_, id) in timers {
            run_loop::remove_timer(editor, id);
        }
    }
}

impl Drop for RunLoop {
    fn drop(&mut self) {
        if thread::current().id() == self.thread {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{PipeReader, Read, Write};
    use std::os::fd::{AsRawFd as _, IntoRawFd as _};

    use vst3::{Class, ComWrapper};

    use super::*;

    struct Counter {
        calls: Cell<u32>,
    }

    impl Class for Counter {
        type Interfaces = (IEventHandler,);
    }

    impl IEventHandlerTrait for Counter {
        unsafe fn onFDIsSet(&self, _fd: FileDescriptor) {
            self.calls.set(self.calls.get() + 1);
        }
    }

    fn turn() {
        run_loop::run_once(None, Some(Duration::ZERO));
    }

    /// Two instances of one module share a descriptor; closing one leaves the other served.
    #[test]
    fn a_shared_descriptor_calls_every_editor_until_it_closes() {
        let (mut reader, mut writer): (PipeReader, _) = std::io::pipe().unwrap();
        let fd = reader.as_raw_fd();
        let (first, second) = (RunLoop::new(), RunLoop::new());
        let handlers = [0, 0].map(|_| {
            ComWrapper::new(Counter {
                calls: Cell::new(0),
            })
        });
        let pointers = handlers
            .each_ref()
            .map(|h| h.to_com_ptr::<IEventHandler>().unwrap());
        for (editor, pointer) in [&first, &second].into_iter().zip(&pointers) {
            // SAFETY: a live handler.
            let result = unsafe { editor.register_event_handler(pointer.as_ptr(), fd) };
            assert_eq!(result, kResultOk);
        }
        writer.write_all(&[1]).unwrap();
        turn();
        assert_eq!(handlers.each_ref().map(|h| h.calls.get()), [1, 1]);

        first.close();
        turn();
        assert_eq!(handlers.each_ref().map(|h| h.calls.get()), [1, 2]);
        // SAFETY: a live handler.
        let late = unsafe { first.register_event_handler(pointers[0].as_ptr(), fd) };
        assert_eq!(late, kResultFalse);

        assert_eq!(
            second.unregister_event_handler(pointers[1].as_ptr()),
            kResultOk
        );
        turn();
        assert_eq!(handlers.each_ref().map(|h| h.calls.get()), [1, 2]);
        reader.read_exact(&mut [0]).unwrap();
    }

    /// A descriptor closed without being unregistered leaves the loop; a later connection that
    /// gets the same number must be watched again.
    #[test]
    fn a_reused_descriptor_number_is_watched_again() {
        let (first_reader, _first_writer) = std::io::pipe().unwrap();
        let fd = first_reader.into_raw_fd();
        let (first, second) = (RunLoop::new(), RunLoop::new());
        let handlers = [0, 0].map(|_| {
            ComWrapper::new(Counter {
                calls: Cell::new(0),
            })
        });
        let pointers = handlers
            .each_ref()
            .map(|h| h.to_com_ptr::<IEventHandler>().unwrap());
        // SAFETY: a live handler.
        let result = unsafe { first.register_event_handler(pointers[0].as_ptr(), fd) };
        assert_eq!(result, kResultOk);
        // SAFETY: `fd` is owned here and not used again as the first pipe.
        assert_eq!(unsafe { libc::close(fd) }, 0);
        turn();

        let (reader, mut writer) = std::io::pipe().unwrap();
        // SAFETY: both are numbers; `dup2` puts the new pipe on the old one.
        assert_eq!(unsafe { libc::dup2(reader.as_raw_fd(), fd) }, fd);
        // SAFETY: a live handler.
        let result = unsafe { second.register_event_handler(pointers[1].as_ptr(), fd) };
        assert_eq!(result, kResultOk);
        writer.write_all(&[1]).unwrap();
        turn();
        assert_eq!(handlers.each_ref().map(|h| h.calls.get()), [0, 1]);
        second.close();
        // SAFETY: the duplicate made above, closed once.
        unsafe { libc::close(fd) };
    }
}
