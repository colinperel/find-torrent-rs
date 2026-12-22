//! The standalone program's job-control signals while fullscreen.
//!
//! An external SIGTSTP, SIGINT, SIGTERM or SIGHUP must not take the process
//! while the terminal is raw in the alternate screen. No handler is installed:
//! [`standalone`] blocks each of them on the original thread before any
//! other thread exists (unless the caller already blocks or ignores it), so
//! every thread inherits the block and the kernel keeps the signal pending.
//! The fullscreen loop, on that same original thread, asks the kernel
//! whether one is pending at moments it chooses: it lets a stop through only
//! after handing the terminal back cooked, and treats an interrupt as an
//! exit through the normal teardown. SIGTERM and SIGHUP take that same path,
//! then the kernel delivers the original signal. SIGCONT withdraws a stop, as
//! for any blocked one. Library callers that never call [`standalone`] get
//! no such ownership: their signals act as they set them.

use nix::sys::signal::{SigSet, Signal};
use std::ffi::c_int;
use std::sync::OnceLock;
use std::thread::{self, ThreadId};

/// Read-only queries of this process's signal state, supplied by the
/// program (the library has no `unsafe` of its own to make them).
#[derive(Clone, Copy)]
pub struct SignalQueries {
    /// The signal is pending for the calling thread or its process.
    pub pending: fn(c_int) -> bool,
    /// The signal's disposition is to ignore it.
    pub ignored: fn(c_int) -> bool,
}

pub(crate) struct Job {
    original: SigSet,
    owned: SigSet,
    pending: fn(c_int) -> bool,
    thread: ThreadId,
}

static JOB: OnceLock<Job> = OnceLock::new();

/// Run `program` as the standalone fullscreen program, which owns SIGTSTP,
/// SIGINT, SIGTERM and SIGHUP while fullscreen.
///
/// Call this from `main` on the original thread before any other thread
/// exists: a thread started earlier would not inherit the block and could
/// take a stop or an interrupt with the terminal raw. Every process started
/// from the fullscreen interface gets the mask this thread had on entry.
pub fn standalone<T>(queries: SignalQueries, program: impl FnOnce() -> T) -> T {
    if JOB.get().is_none()
        && let Ok(original) = SigSet::thread_get_mask()
    {
        let mut owned = SigSet::empty();
        for signal in [
            Signal::SIGTSTP,
            Signal::SIGINT,
            Signal::SIGTERM,
            Signal::SIGHUP,
        ] {
            if !original.contains(signal) && !(queries.ignored)(signal as c_int) {
                owned.add(signal);
            }
        }
        if owned.thread_block().is_ok() {
            let _ = JOB.set(Job {
                original,
                owned,
                pending: queries.pending,
                thread: thread::current().id(),
            });
            let result = program();
            // Terminal restored and confirmed work reported. A pending
            // termination must still look like a signal exit to the shell.
            // SIGINT remains a normal quit; take stops only in the loop.
            owned.remove(Signal::SIGINT);
            owned.remove(Signal::SIGTSTP);
            let _ = owned.thread_unblock();
            return result;
        }
    }
    program()
}

/// The mask the program had before [`standalone`] blocked anything, for
/// processes started from the fullscreen interface.
pub(crate) fn original_mask() -> Option<SigSet> {
    JOB.get().map(|job| job.original)
}

/// The signals this thread owns: only the original thread asks about and
/// takes them (macOS posts a signal that every thread blocks to the first).
pub(crate) fn job() -> Option<&'static Job> {
    JOB.get().filter(|job| job.thread == thread::current().id())
}

impl Job {
    fn pending(&self, signal: Signal) -> bool {
        self.owned.contains(signal) && (self.pending)(signal as c_int)
    }

    /// An interrupt or termination is pending: exit through normal teardown.
    pub(crate) fn interrupted(&self) -> bool {
        self.pending(Signal::SIGINT)
            || self.pending(Signal::SIGTERM)
            || self.pending(Signal::SIGHUP)
    }

    /// A stop is pending: hand the terminal back, then [`Job::take_stop`].
    pub(crate) fn stop_pending(&self) -> bool {
        self.pending(Signal::SIGTSTP)
    }

    /// Let a pending stop take the process now, under its default action;
    /// returns once the process is continued (at once if a SIGCONT withdrew
    /// it meanwhile).
    pub(crate) fn take_stop(&self) -> std::io::Result<()> {
        let stop = SigSet::from(Signal::SIGTSTP);
        stop.thread_unblock()?;
        stop.thread_block()?;
        Ok(())
    }
}
