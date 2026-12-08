//! Signal dispositions, wake-up sockets, and `errno`, shared by the program
//! and its prompt child.

use std::ffi::c_int;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};

/// A disposition replaced by [`Handler::install`], put back on drop.
pub(crate) struct Handler {
    signal: c_int,
    previous: libc::sigaction,
}

impl Handler {
    /// Route `signal` to [`record`], unless it is ignored (an ignored signal
    /// stays ignored, as the shell that started the program intended) or
    /// `keep_ignored` is false.
    pub(crate) fn install(signal: c_int, keep_ignored: bool) -> io::Result<Option<Self>> {
        let previous = query(signal)?;
        if keep_ignored && previous.sa_sigaction == libc::SIG_IGN {
            return Ok(None);
        }
        set(signal, record as extern "C" fn(c_int) as libc::sighandler_t)?;
        Ok(Some(Self { signal, previous }))
    }

    /// Run `body` with the previous disposition in place, then reinstall.
    pub(crate) fn suspended<T>(&self, body: impl FnOnce() -> T) -> T {
        // SAFETY: `previous` is a disposition sigaction returned.
        unsafe { libc::sigaction(self.signal, &self.previous, ptr::null_mut()) };
        let result = body();
        let _ = set(
            self.signal,
            record as extern "C" fn(c_int) as libc::sighandler_t,
        );
        result
    }
}

impl Drop for Handler {
    fn drop(&mut self) {
        // SAFETY: `previous` is a disposition sigaction returned.
        unsafe { libc::sigaction(self.signal, &self.previous, ptr::null_mut()) };
    }
}

fn zeroed_action() -> libc::sigaction {
    // SAFETY: `sigaction` is a plain C struct for which all zeroes is a
    // valid value (`SIG_DFL`, no flags, an empty mask).
    unsafe { MaybeUninit::zeroed().assume_init() }
}

fn query(signal: c_int) -> io::Result<libc::sigaction> {
    let mut previous = zeroed_action();
    // SAFETY: a null new action only reads the current one into `previous`.
    if unsafe { libc::sigaction(signal, ptr::null(), &mut previous) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(previous)
}

/// Set `signal`'s disposition to `handler` (or `SIG_DFL`), restarting
/// interrupted system calls in other threads.
pub(crate) fn set(signal: c_int, handler: libc::sighandler_t) -> io::Result<()> {
    let mut action = zeroed_action();
    action.sa_sigaction = handler;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: `sa_mask` is a sigset_t owned here.
    unsafe { libc::sigemptyset(&mut action.sa_mask) };
    // SAFETY: a fully initialized action; `record` is async-signal-safe.
    if unsafe { libc::sigaction(signal, &action, ptr::null_mut()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Signals received and not yet taken, one bit per number.
static PENDING: AtomicU64 = AtomicU64::new(0);
/// Written to on every signal, so a `poll` including [`Wake`] returns.
static WAKE: AtomicI32 = AtomicI32::new(-1);

/// Records the signal and wakes the poll. Only async-signal-safe calls.
extern "C" fn record(signal: c_int) {
    if let Ok(bit) = u32::try_from(signal) {
        PENDING.fetch_or(1u64.checked_shl(bit).unwrap_or(0), Ordering::SeqCst);
    }
    let fd = WAKE.load(Ordering::SeqCst);
    if fd >= 0 {
        let saved = errno();
        // SAFETY: writing one byte from a static buffer; a full or closed
        // socket only fails the write.
        unsafe { libc::write(fd, b"!".as_ptr().cast(), 1) };
        set_errno(saved);
    }
}

/// Take the signals recorded since the last call.
pub(crate) fn take_pending() -> u64 {
    PENDING.swap(0, Ordering::SeqCst)
}

pub(crate) fn is_set(pending: u64, signal: c_int) -> bool {
    u32::try_from(signal).is_ok_and(|bit| pending & 1u64.checked_shl(bit).unwrap_or(0) != 0)
}

/// The receiving end of the signal wake-up, registered while it lives.
pub(crate) struct Wake {
    reader: UnixStream,
    _writer: UnixStream,
}

impl Wake {
    pub(crate) fn new() -> io::Result<Self> {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        writer.set_nonblocking(true)?;
        WAKE.store(writer.as_raw_fd(), Ordering::SeqCst);
        Ok(Self {
            reader,
            _writer: writer,
        })
    }

    pub(crate) fn fd(&self) -> c_int {
        self.reader.as_raw_fd()
    }

    pub(crate) fn drain(&self) {
        let mut buf = [0u8; 64];
        while io::Read::read(&mut &self.reader, &mut buf).is_ok_and(|n| n > 0) {}
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        WAKE.store(-1, Ordering::SeqCst);
    }
}

/// Wait until one of `fds` is ready; `false` when a signal interrupted.
pub(crate) fn poll(fds: &mut [libc::pollfd]) -> io::Result<bool> {
    let count = libc::nfds_t::try_from(fds.len()).unwrap_or(libc::nfds_t::MAX);
    // SAFETY: `fds` is a valid, exclusively borrowed array of `count`.
    if unsafe { libc::poll(fds.as_mut_ptr(), count, -1) } >= 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        Ok(false)
    } else {
        Err(error)
    }
}

pub(crate) fn pollfd(fd: c_int) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

#[cfg(target_os = "linux")]
fn errno_location() -> *mut c_int {
    // SAFETY: returns the calling thread's errno; no preconditions.
    unsafe { libc::__errno_location() }
}

#[cfg(not(target_os = "linux"))]
fn errno_location() -> *mut c_int {
    // SAFETY: returns the calling thread's errno; no preconditions.
    unsafe { libc::__error() }
}

fn errno() -> c_int {
    // SAFETY: the thread's own errno is always valid to read.
    unsafe { errno_location().read() }
}

fn set_errno(value: c_int) {
    // SAFETY: the thread's own errno is always valid to write.
    unsafe { errno_location().write(value) };
}
