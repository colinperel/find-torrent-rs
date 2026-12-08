//! Signal dispositions, signal masks, the signal wake-up, and `errno`,
//! shared by the program and its prompt child.

use std::ffi::c_int;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::OnceLock;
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
/// Counts signals received, so their order is known.
static RECEIVED: AtomicU64 = AtomicU64::new(0);
/// For each signal number, the count when it was last received.
static LAST: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
/// The write end of [`wake`]'s socket pair, set once it exists and never
/// closed, so a handler that loaded it writes to that socket and no other.
static WAKE_WRITER: AtomicI32 = AtomicI32::new(-1);
static WAKE: OnceLock<Wake> = OnceLock::new();

/// Records the signal and wakes the poll. Only async-signal-safe calls.
extern "C" fn record(signal: c_int) {
    if let Ok(bit) = u32::try_from(signal) {
        if let Some(last) = usize::try_from(bit).ok().and_then(|index| LAST.get(index)) {
            last.store(
                RECEIVED.fetch_add(1, Ordering::SeqCst) + 1,
                Ordering::SeqCst,
            );
        }
        PENDING.fetch_or(1u64.checked_shl(bit).unwrap_or(0), Ordering::SeqCst);
    }
    let fd = WAKE_WRITER.load(Ordering::SeqCst);
    if fd >= 0 {
        let saved = errno();
        // SAFETY: writing one byte from a static buffer to a descriptor
        // that stays open for the life of the process; a full socket only
        // fails the write.
        unsafe { libc::write(fd, b"!".as_ptr().cast(), 1) };
        set_errno(saved);
    }
}

/// When `signal` was last received, as a count that only grows; 0 if
/// never while handled here.
pub(crate) fn received_at(signal: c_int) -> u64 {
    usize::try_from(signal)
        .ok()
        .and_then(|index| LAST.get(index))
        .map_or(0, |last| last.load(Ordering::SeqCst))
}

/// Take the signals recorded since the last call.
pub(crate) fn take_pending() -> u64 {
    PENDING.swap(0, Ordering::SeqCst)
}

/// Forget the signals in `signals` recorded so far.
pub(crate) fn discard(signals: u64) {
    PENDING.fetch_and(!signals, Ordering::SeqCst);
}

/// The bits for `signals`.
pub(crate) fn mask(signals: &[c_int]) -> u64 {
    signals
        .iter()
        .filter_map(|&signal| u32::try_from(signal).ok())
        .fold(0, |mask, bit| mask | 1u64.checked_shl(bit).unwrap_or(0))
}

pub(crate) fn is_set(pending: u64, signal: c_int) -> bool {
    pending & mask(&[signal]) != 0
}

/// The signal wake-up: a socket pair [`record`] writes one byte to, so a
/// `poll` that includes [`Wake::fd`] returns on every signal.
pub(crate) struct Wake {
    reader: UnixStream,
    writer: UnixStream,
}

/// This process's wake-up, emptied. It is made once and kept for the life
/// of the process: a handler still running on another thread after a
/// prompt ends then never writes to a descriptor reused since.
pub(crate) fn wake() -> io::Result<&'static Wake> {
    if WAKE.get().is_none() {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        writer.set_nonblocking(true)?;
        // Another thread may have made one first; then this one is dropped
        // before any handler can see it.
        let _ = WAKE.set(Wake { reader, writer });
    }
    let wake = WAKE
        .get()
        .ok_or_else(|| io::Error::other("no signal wake-up"))?;
    WAKE_WRITER.store(wake.writer.as_raw_fd(), Ordering::SeqCst);
    wake.drain();
    Ok(wake)
}

impl Wake {
    pub(crate) fn fd(&self) -> c_int {
        self.reader.as_raw_fd()
    }

    pub(crate) fn drain(&self) {
        let mut buf = [0u8; 64];
        while io::Read::read(&mut &self.reader, &mut buf).is_ok_and(|n| n > 0) {}
    }
}

fn signal_set(signals: &[c_int]) -> libc::sigset_t {
    let mut set = MaybeUninit::<libc::sigset_t>::zeroed();
    // SAFETY: `set` is a writable sigset_t.
    unsafe { libc::sigemptyset(set.as_mut_ptr()) };
    for &signal in signals {
        // SAFETY: as above; an invalid number only fails the call.
        unsafe { libc::sigaddset(set.as_mut_ptr(), signal) };
    }
    // SAFETY: initialized by sigemptyset.
    unsafe { set.assume_init() }
}

/// Change this thread's signal mask (`how` as for `pthread_sigmask`);
/// the mask before.
fn change_mask(how: c_int, signals: &[c_int]) -> io::Result<libc::sigset_t> {
    let set = signal_set(signals);
    let mut previous = signal_set(&[]);
    // SAFETY: both sets are valid for the call.
    let status = unsafe { libc::pthread_sigmask(how, &set, &mut previous) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    Ok(previous)
}

fn set_mask(mask: &libc::sigset_t) {
    // SAFETY: `mask` is a valid set; a null old set is allowed.
    unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, ptr::null_mut()) };
}

/// Run `body` with `signals` blocked on this thread; they stay pending
/// until it returns.
pub(crate) fn blocking<T>(signals: &[c_int], body: impl FnOnce() -> T) -> io::Result<T> {
    let previous = change_mask(libc::SIG_BLOCK, signals)?;
    let result = body();
    set_mask(&previous);
    Ok(result)
}

/// Block no signal on this thread.
pub(crate) fn unblock_all() -> io::Result<()> {
    change_mask(libc::SIG_SETMASK, &[]).map(|_| ())
}

/// Send `signal` to this process again under its disposition now, as it
/// was first sent to the process. A default action (ending or stopping the
/// process) takes effect before this returns, on this thread even if the
/// thread blocks the signal: the signal was delivered once, so some thread
/// takes it, and the whole process ends or stops either way. A handler
/// instead runs on whichever thread leaves the signal unblocked, as for
/// any signal sent to the process.
pub(crate) fn replay(signal: c_int) {
    let raise = || {
        // SAFETY: raising a signal has no memory-safety preconditions; an
        // unblocked one is delivered to this thread before `raise` returns.
        unsafe { libc::raise(signal) };
    };
    let blocked = change_mask(libc::SIG_BLOCK, &[])
        // SAFETY: `mask` is a valid set.
        .map(|mask| unsafe { libc::sigismember(&mask, signal) } == 1)
        .unwrap_or(false);
    if !blocked {
        return raise();
    }
    let default = query(signal).is_ok_and(|action| action.sa_sigaction == libc::SIG_DFL);
    if default {
        if let Ok(previous) = change_mask(libc::SIG_UNBLOCK, &[signal]) {
            raise();
            set_mask(&previous);
        }
    } else {
        let process = std::process::id().cast_signed();
        // SAFETY: sending a signal has no memory-safety preconditions.
        unsafe { libc::kill(process, signal) };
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
