//! Timers and file descriptors for plugin editors on the plugin main thread.
//!
//! An editor on Linux has no toolkit event loop of its own to run in: it asks its host to call it
//! back when a file descriptor (usually its X11 connection) is ready, or every few milliseconds
//! (CLAP `posix-fd-support` and `timer-support`). This module is that loop. It knows no plugin
//! format: a format registers a callback under an [`Owner`] and everything the owner registered
//! goes away when the [`Owner`] is dropped.
//!
//! The registry is per thread, and only the plugin main thread's one is ever run: register from
//! that thread only. On Linux the [`ThreadExecutor`](crate::executor::ThreadExecutor) runs it
//! between its jobs ([`run_once`]); callbacks therefore run on the plugin main thread.

// Only Linux turns the loop; elsewhere the registry is compiled for its tests.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The shortest timer period the loop accepts (a shorter request is raised to it).
pub const MIN_PERIOD: Duration = Duration::from_millis(1);

/// What a file descriptor is watched for, or what happened to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Events {
    /// There is something to read.
    pub read: bool,
    /// Writing would not block.
    pub write: bool,
    /// An error or a hang-up.
    pub error: bool,
}

/// A timer callback; the argument is the id [`add_timer`] answered.
pub type OnTimer = Rc<dyn Fn(u32)>;
/// A file descriptor callback: the descriptor and what happened to it.
pub type OnFd = Rc<dyn Fn(i32, Events)>;

/// Who registered something. Dropping it removes all of its registrations on the dropping
/// thread (drop it on the thread that registered).
#[derive(Debug)]
pub struct Owner(u64);

impl Owner {
    /// A new owner, different from every other one.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// The key registrations are made under.
    pub fn key(&self) -> OwnerKey {
        OwnerKey(self.0)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let key = self.key();
        // The thread's registry is gone when the thread is ending: nothing left to remove.
        let retired = LOOP.try_with(|cell| {
            cell.try_borrow_mut().ok().map(|mut registry| {
                registry.remove_owner(key);
                registry.take_retired()
            })
        });
        drop(retired);
    }
}

/// A copyable name of an [`Owner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerKey(u64);

struct Timer {
    owner: OwnerKey,
    period: Duration,
    due: Instant,
    callback: OnTimer,
}

struct Watch {
    owner: OwnerKey,
    interest: Events,
    callback: OnFd,
}

/// The timers and descriptors of one thread.
#[derive(Default)]
struct Registry {
    timers: BTreeMap<u32, Timer>,
    fds: BTreeMap<i32, Watch>,
    last_timer: u32,
    /// What was removed and not dropped yet: a callback can own a plugin object whose release
    /// calls back into the loop, so it is dropped once the registry is no longer borrowed.
    retired_timers: Vec<Timer>,
    retired_fds: Vec<Watch>,
}

impl Registry {
    fn add_timer(
        &mut self,
        owner: OwnerKey,
        period: Duration,
        now: Instant,
        callback: OnTimer,
    ) -> u32 {
        let period = period.max(MIN_PERIOD);
        self.last_timer += 1;
        let id = self.last_timer;
        let due = now + period;
        self.timers.insert(
            id,
            Timer {
                owner,
                period,
                due,
                callback,
            },
        );
        id
    }

    fn remove_timer(&mut self, owner: OwnerKey, id: u32) -> bool {
        let owned = self.timers.get(&id).is_some_and(|t| t.owner == owner);
        if owned {
            self.retired_timers.extend(self.timers.remove(&id));
        }
        owned
    }

    fn add_fd(&mut self, owner: OwnerKey, fd: i32, interest: Events, callback: OnFd) -> bool {
        if fd < 0 || self.fds.contains_key(&fd) {
            return false;
        }
        self.fds.insert(
            fd,
            Watch {
                owner,
                interest,
                callback,
            },
        );
        true
    }

    fn modify_fd(&mut self, owner: OwnerKey, fd: i32, interest: Events) -> bool {
        match self.fds.get_mut(&fd) {
            Some(watch) if watch.owner == owner => {
                watch.interest = interest;
                true
            }
            _ => false,
        }
    }

    fn remove_fd(&mut self, owner: OwnerKey, fd: i32) -> bool {
        let owned = self.fds.get(&fd).is_some_and(|w| w.owner == owner);
        if owned {
            self.retired_fds.extend(self.fds.remove(&fd));
        }
        owned
    }

    fn remove_owner(&mut self, owner: OwnerKey) {
        let timers = self.timers.extract_if(.., |_, t| t.owner == owner);
        self.retired_timers.extend(timers.map(|(_, timer)| timer));
        let fds = self.fds.extract_if(.., |_, w| w.owner == owner);
        self.retired_fds.extend(fds.map(|(_, watch)| watch));
    }

    /// Hands out what was removed, to be dropped outside the borrow.
    fn take_retired(&mut self) -> (Vec<Timer>, Vec<Watch>) {
        (
            std::mem::take(&mut self.retired_timers),
            std::mem::take(&mut self.retired_fds),
        )
    }

    /// When the next timer is due.
    fn next_due(&self) -> Option<Instant> {
        self.timers.values().map(|t| t.due).min()
    }

    /// The timers due at `now`, each moved on by its period. A timer that fell more than a
    /// period behind skips the ticks it missed rather than firing them in a burst.
    fn take_due(&mut self, now: Instant) -> Vec<u32> {
        let mut due = Vec::new();
        for (id, timer) in &mut self.timers {
            if timer.due <= now {
                due.push(*id);
                timer.due += timer.period;
                if timer.due <= now {
                    timer.due = now + timer.period;
                }
            }
        }
        due
    }
}

thread_local! {
    static LOOP: RefCell<Registry> = RefCell::new(Registry::default());
}

fn with<T>(work: impl FnOnce(&mut Registry) -> T) -> T {
    let (result, retired) = LOOP.with(|cell| {
        let mut registry = cell.borrow_mut();
        let result = work(&mut registry);
        (result, registry.take_retired())
    });
    drop(retired);
    result
}

/// Calls `callback` every `period` (at least [`MIN_PERIOD`]); answers the timer's id.
pub fn add_timer(owner: OwnerKey, period: Duration, callback: OnTimer) -> u32 {
    with(|r| r.add_timer(owner, period, Instant::now(), callback))
}

/// Stops the timer `id` of `owner`; false when it has no such timer.
pub fn remove_timer(owner: OwnerKey, id: u32) -> bool {
    with(|r| r.remove_timer(owner, id))
}

/// Watches `fd` for `interest`; false when the descriptor is already watched.
pub fn add_fd(owner: OwnerKey, fd: i32, interest: Events, callback: OnFd) -> bool {
    with(|r| r.add_fd(owner, fd, interest, callback))
}

/// Changes what `fd` is watched for; false when `owner` does not watch it.
pub fn modify_fd(owner: OwnerKey, fd: i32, interest: Events) -> bool {
    with(|r| r.modify_fd(owner, fd, interest))
}

/// Stops watching `fd`; false when `owner` does not watch it.
pub fn remove_fd(owner: OwnerKey, fd: i32) -> bool {
    with(|r| r.remove_fd(owner, fd))
}

/// Runs the callbacks of the timers that are due.
#[cfg(target_os = "linux")]
fn run_timers() {
    for id in with(|r| r.take_due(Instant::now())) {
        // Looked up one by one: an earlier callback may have removed this timer. The registry
        // is not borrowed while the callback runs, so it may register and remove.
        let callback = with(|r| r.timers.get(&id).map(|t| Rc::clone(&t.callback)));
        if let Some(callback) = callback {
            callback(id);
        }
    }
}

/// One turn of the loop: waits until `wake` is readable, a watched descriptor is ready, a timer
/// is due or `max_wait` has passed, then runs the callbacks of what happened, on the calling
/// thread.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
pub fn run_once(wake: Option<std::os::fd::RawFd>, max_wait: Option<Duration>) {
    let entry = |fd: i32, events: libc::c_short| libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let mut polled: Vec<libc::pollfd> =
        wake.map(|fd| entry(fd, libc::POLLIN)).into_iter().collect();
    let first_watched = polled.len();
    let due = with(|r| {
        for (fd, watch) in &r.fds {
            let mut events = 0;
            if watch.interest.read {
                events |= libc::POLLIN;
            }
            if watch.interest.write {
                events |= libc::POLLOUT;
            }
            polled.push(entry(*fd, events));
        }
        r.next_due()
    });
    let until_due = due.map(|due| due.saturating_duration_since(Instant::now()));
    let wait = match (until_due, max_wait) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    // Rounded up: a wait that ends just before a timer is due would spin.
    let millis = wait.map_or(-1, |wait| {
        i32::try_from(wait.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX)
    });
    // SAFETY: `polled` is a valid array of that many entries for the duration of the call.
    let ready = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, millis) };
    run_timers();
    if ready <= 0 {
        return;
    }
    for ready in &polled[first_watched..] {
        if ready.revents == 0 {
            continue;
        }
        if ready.revents & libc::POLLNVAL != 0 {
            // Closed without being unregistered: watching it on would spin.
            with(|r| r.retired_fds.extend(r.fds.remove(&ready.fd)));
            continue;
        }
        let events = Events {
            read: ready.revents & libc::POLLIN != 0,
            write: ready.revents & libc::POLLOUT != 0,
            error: ready.revents & (libc::POLLERR | libc::POLLHUP) != 0,
        };
        let callback = with(|r| r.fds.get(&ready.fd).map(|w| Rc::clone(&w.callback)));
        if let Some(callback) = callback {
            callback(ready.fd, events);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing() -> OnTimer {
        Rc::new(|_| {})
    }

    #[test]
    fn a_timer_fires_once_a_period_without_drifting_or_bursting() {
        let mut registry = Registry::default();
        let owner = Owner::new();
        let start = Instant::now();
        let ms = Duration::from_millis;
        let id = registry.add_timer(owner.key(), ms(10), start, nothing());
        assert!(registry.take_due(start + ms(9)).is_empty());
        // Served late: the next tick is still on the 10 ms grid.
        assert_eq!(registry.take_due(start + ms(13)), [id]);
        assert_eq!(registry.next_due(), Some(start + ms(20)));
        // Far behind: one call, not one per missed tick.
        assert_eq!(registry.take_due(start + ms(75)), [id]);
        assert!(registry.take_due(start + ms(75)).is_empty());
        assert_eq!(registry.next_due(), Some(start + ms(85)));
    }

    #[test]
    fn a_period_of_zero_is_raised_and_only_the_owner_changes_its_registrations() {
        let mut registry = Registry::default();
        let (mine, other) = (Owner::new(), Owner::new());
        let start = Instant::now();
        let id = registry.add_timer(mine.key(), Duration::ZERO, start, nothing());
        assert_eq!(registry.next_due(), Some(start + MIN_PERIOD));
        assert!(!registry.remove_timer(other.key(), id));
        assert!(registry.remove_timer(mine.key(), id));
        assert!(registry.next_due().is_none());

        let watch = Events {
            read: true,
            ..Events::default()
        };
        assert!(registry.add_fd(mine.key(), 5, watch, Rc::new(|_, _| {})));
        assert!(!registry.add_fd(other.key(), 5, watch, Rc::new(|_, _| {})));
        assert!(!registry.add_fd(mine.key(), -1, watch, Rc::new(|_, _| {})));
        assert!(!registry.modify_fd(other.key(), 5, Events::default()));
        assert!(registry.modify_fd(mine.key(), 5, Events::default()));
        assert!(!registry.remove_fd(other.key(), 5));
        assert!(registry.remove_fd(mine.key(), 5));
    }

    /// A callback can hold the last reference to a plugin object whose release unregisters.
    #[test]
    fn what_a_removed_callback_owns_may_call_the_loop_while_it_is_dropped() {
        struct Unregisters(OwnerKey);
        impl Drop for Unregisters {
            fn drop(&mut self) {
                let _ = remove_timer(self.0, u32::MAX);
            }
        }
        let owner = Owner::new();
        let key = owner.key();
        let hour = Duration::from_secs(3600);
        let holding = || -> OnTimer {
            let held = Unregisters(key);
            Rc::new(move |_| {
                let _ = &held;
            })
        };
        let timer = add_timer(key, hour, holding());
        assert!(remove_timer(key, timer));
        let _ = add_timer(key, hour, holding());
        drop(owner);
    }

    #[test]
    fn dropping_an_owner_removes_what_it_registered_and_nothing_else() {
        let (gone, kept) = (Owner::new(), Owner::new());
        let hour = Duration::from_secs(3600);
        let gone_timer = add_timer(gone.key(), hour, nothing());
        let kept_timer = add_timer(kept.key(), hour, nothing());
        assert!(add_fd(
            gone.key(),
            900,
            Events::default(),
            Rc::new(|_, _| {})
        ));
        let gone_key = gone.key();
        drop(gone);
        assert!(!remove_timer(gone_key, gone_timer));
        assert!(!remove_fd(gone_key, 900));
        assert!(remove_timer(kept.key(), kept_timer));
    }
}
