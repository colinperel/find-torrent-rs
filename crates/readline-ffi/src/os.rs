//! Signal dispositions, signal masks, pending signals, the signal wake-ups,
//! and `errno`, shared by the program and its prompt child.

use std::ffi::c_int;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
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
/// The write end of [`wake`]'s socket pair, set once it exists and never
/// closed, so a handler that loaded it writes to that socket and no other.
static WAKE_WRITER: AtomicI32 = AtomicI32::new(-1);
static WAKE: OnceLock<Wake> = OnceLock::new();

/// Records the signal and wakes the poll. Only async-signal-safe calls.
extern "C" fn record(signal: c_int) {
    if let Ok(bit) = u32::try_from(signal) {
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

/// Take the signals recorded since the last call.
pub(crate) fn take_pending() -> u64 {
    PENDING.swap(0, Ordering::SeqCst)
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

pub(crate) fn set_mask(mask: &libc::sigset_t) {
    // SAFETY: `mask` is a valid set; a null old set is allowed.
    unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, mask, ptr::null_mut()) };
}

/// This thread's signal mask.
pub(crate) fn thread_mask() -> io::Result<libc::sigset_t> {
    change_mask(libc::SIG_BLOCK, &[])
}

/// Block `signal` on this thread.
pub(crate) fn block(signal: c_int) -> io::Result<()> {
    change_mask(libc::SIG_BLOCK, &[signal]).map(|_| ())
}

/// Unblock `signal` on this thread, then block it again: one pending for
/// this thread or its process is delivered in between, under the
/// process's disposition, before this returns (a default stop returns
/// once the process is continued).
pub(crate) fn deliver(signal: c_int) -> io::Result<()> {
    change_mask(libc::SIG_UNBLOCK, &[signal])?;
    block(signal)
}

pub(crate) fn contains(set: &libc::sigset_t, signal: c_int) -> bool {
    // SAFETY: `set` is a valid set.
    unsafe { libc::sigismember(set, signal) == 1 }
}

/// `signal` is pending for this thread or its process: generated while
/// blocked, and neither delivered nor withdrawn since. (A SIGCONT, whatever
/// its disposition or mask, withdraws a pending stop.)
pub(crate) fn is_pending(signal: c_int) -> bool {
    let mut set = signal_set(&[]);
    // SAFETY: `set` is a writable set.
    let read = unsafe { libc::sigpending(&mut set) } == 0;
    read && contains(&set, signal)
}

/// `signal` is ignored.
pub(crate) fn is_ignored(signal: c_int) -> bool {
    query(signal).is_ok_and(|action| action.sa_sigaction == libc::SIG_IGN)
}

/// How many threads this process has, where the system says.
#[cfg(target_os = "linux")]
pub(crate) fn thread_count() -> Option<usize> {
    Some(std::fs::read_dir("/proc/self/task").ok()?.count())
}

/// How many threads this process has, where the system says.
#[cfg(target_os = "macos")]
pub(crate) fn thread_count() -> Option<usize> {
    let mut info = MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = c_int::try_from(size_of::<libc::proc_taskinfo>()).ok()?;
    // SAFETY: no arguments.
    let pid = unsafe { libc::getpid() };
    // SAFETY: `info` is a writable buffer of `size` bytes for this flavor.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if filled != size {
        return None;
    }
    // SAFETY: filled in above.
    usize::try_from(unsafe { info.assume_init() }.pti_threadnum).ok()
}

/// Becomes readable when SIGTSTP is sent to this process, without taking
/// the signal: while every thread blocks it, it stays pending for the
/// kernel to deliver or withdraw. Only a reason to look again with
/// [`is_pending`], never the answer.
pub(crate) struct StopNotice {
    fd: OwnedFd,
}

static STOP_NOTICE: OnceLock<StopNotice> = OnceLock::new();

/// This process's stop notice, made on first use and kept for its life.
pub(crate) fn stop_notice() -> io::Result<&'static StopNotice> {
    if STOP_NOTICE.get().is_none() {
        // Another thread may have made one first; then this one is closed.
        let _ = STOP_NOTICE.set(StopNotice::new()?);
    }
    STOP_NOTICE
        .get()
        .ok_or_else(|| io::Error::other("no stop notice"))
}

impl StopNotice {
    /// A signalfd, which is readable while SIGTSTP is pending for the
    /// polling thread or its process and is never read.
    #[cfg(target_os = "linux")]
    fn new() -> io::Result<Self> {
        let set = signal_set(&[libc::SIGTSTP]);
        // SAFETY: `set` is a valid set; -1 asks for a new descriptor.
        let fd = unsafe { libc::signalfd(-1, &set, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            // SAFETY: a fresh descriptor owned by nothing else.
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        })
    }

    /// A kqueue watching SIGTSTP, which records every attempt to deliver
    /// it, blocked or not, and takes nothing. A kqueue is not inherited
    /// across `fork`.
    #[cfg(target_os = "macos")]
    fn new() -> io::Result<Self> {
        // SAFETY: no arguments.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let notice = Self {
            // SAFETY: a fresh descriptor owned by nothing else.
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        };
        // SAFETY: all zeroes is a valid kevent; the fields used are set
        // below.
        let mut change: libc::kevent = unsafe { MaybeUninit::zeroed().assume_init() };
        change.ident = libc::uintptr_t::try_from(libc::SIGTSTP).unwrap_or_default();
        change.filter = libc::EVFILT_SIGNAL;
        change.flags = libc::EV_ADD | libc::EV_CLEAR;
        // SAFETY: one valid change, no events requested.
        let status = unsafe {
            libc::kevent(
                notice.fd.as_raw_fd(),
                &change,
                1,
                ptr::null_mut(),
                0,
                ptr::null(),
            )
        };
        if status < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(notice)
    }

    pub(crate) fn fd(&self) -> c_int {
        self.fd.as_raw_fd()
    }

    /// Forget the attempts seen so far. A signalfd keeps no record of its
    /// own: it stays readable exactly while the signal is pending.
    pub(crate) fn drain(&self) {
        #[cfg(target_os = "macos")]
        {
            let mut events = [MaybeUninit::<libc::kevent>::zeroed(); 4];
            let now = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: `events` is a writable array of its length; a zero
            // timeout does not wait.
            while unsafe {
                libc::kevent(
                    self.fd.as_raw_fd(),
                    ptr::null(),
                    0,
                    events.as_mut_ptr().cast(),
                    4,
                    &now,
                )
            } > 0
            {}
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("readline-ffi's job control is written for Linux and macOS only");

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
    poll_for(fds, -1)
}

/// Like `poll`, also returning `true` (with empty revents) on timeout.
pub(crate) fn poll_for(fds: &mut [libc::pollfd], timeout_ms: c_int) -> io::Result<bool> {
    let count = libc::nfds_t::try_from(fds.len()).unwrap_or(libc::nfds_t::MAX);
    // SAFETY: `fds` is a valid, exclusively borrowed array of `count`.
    if unsafe { libc::poll(fds.as_mut_ptr(), count, timeout_ms) } >= 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        Ok(false)
    } else {
        Err(error)
    }
}

/// Read-only `poll_for` fallback for a macOS controlling-terminal alias.
#[cfg(target_os = "macos")]
pub(crate) fn select_readable(fds: &mut [libc::pollfd], timeout_ms: c_int) -> io::Result<bool> {
    // SAFETY: an all-zero fd_set is empty.
    let mut read: libc::fd_set = unsafe { MaybeUninit::zeroed().assume_init() };
    let mut nfds = 0;
    for entry in fds.iter() {
        if entry.fd.cast_unsigned() as usize >= libc::FD_SETSIZE {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // SAFETY: the descriptor is in range and the set is writable.
        unsafe { libc::FD_SET(entry.fd, &mut read) };
        nfds = nfds.max(entry.fd + 1);
    }
    let mut timeout = libc::timeval {
        tv_sec: (timeout_ms / 1000).into(),
        tv_usec: (timeout_ms % 1000) * 1000,
    };
    let wait = if timeout_ms < 0 {
        ptr::null_mut()
    } else {
        &mut timeout
    };
    // SAFETY: read includes only descriptors below nfds, the other sets
    // are null, and wait is null or points at a writable timeval.
    if unsafe { libc::select(nfds, &mut read, ptr::null_mut(), ptr::null_mut(), wait) } < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok(false)
        } else {
            Err(error)
        };
    }
    for entry in fds {
        // SAFETY: the same range-checked descriptor and valid set.
        let ready = unsafe { libc::FD_ISSET(entry.fd, &read) };
        entry.revents = if ready { libc::POLLIN } else { 0 };
    }
    Ok(true)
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
