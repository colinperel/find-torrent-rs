//! Safe, minimal access to the installed GNU Readline 8 for line prompts.
//!
//! This crate is the only place in find-torrent that uses `unsafe`. It
//! binds the few Readline symbols the prompts need (see [`sys`]) and
//! exposes one process-wide [`Readline`] session behind a lock. GNU Readline
//! is GPL-3.0-or-later; see this crate's `README.md`.
//!
//! # Invariants the safe API maintains
//!
//! * **One owner.** Readline keeps its state in process globals. Every call
//!   into it happens while the [`lock`] guard is held, and the Rust callbacks
//!   Readline makes ([`getc`], [`on_line`]) run on that same thread inside
//!   `rl_callback_read_char`.
//! * **Streams.** Readline uses its defaults, the C `stdin` and `stdout`
//!   streams on descriptors 0 and 1. This crate never opens, closes, or
//!   replaces them. Input bytes are read one at a time from the descriptor
//!   behind `rl_instream` by [`getc`], so bytes after a line stay queued in
//!   the kernel for the next prompt. Readline's buffered output is flushed
//!   after every call that can draw.
//! * **Memory.** Lines Readline returns are copied and released with
//!   `rl_free` exactly once. Strings passed in are copied by Readline
//!   (`rl_callback_handler_install`, `add_history`) or are owned by the
//!   session for as long as Readline may read them (`rl_terminal_name`).
//!   History lives in memory only; nothing is written to disk.
//! * **No unwinding or `longjmp` across Rust.** The callbacks cannot panic
//!   and call only `rl_resize_terminal` and `rl_callback_handler_remove`,
//!   neither of which jumps. Readline's own `longjmp` (key-sequence abort)
//!   returns into `rl_callback_read_char`, which is entered from Rust and
//!   has no Rust frames above its `setjmp`.
//! * **Signals.** Readline installs no handlers (`rl_catch_signals = 0`,
//!   `rl_catch_sigwinch = 0`). For the duration of [`Readline::read_line`]
//!   this crate installs async-signal-safe handlers for INT, TERM, HUP,
//!   QUIT, and WINCH (unless the signal is ignored) that only set a
//!   per-signal flag and write a byte to a wake socket. The prompt thread
//!   polls standard input together with that socket, so a signal delivered
//!   to any thread, or before the poll begins, wakes it. Previous
//!   dispositions are restored before `read_line` returns.
//! * **Environment and locale.** Readline is told not to export `LINES` and
//!   `COLUMNS` (`rl_change_environment = 0`); this crate never sets
//!   environment variables. Readline calls `setlocale(LC_CTYPE, …)` from
//!   the environment on every initialization; [`set_locale_before_main`]
//!   makes that same call once before `main`, while the process has one
//!   thread, so Readline's later calls name the locale already in force and
//!   change nothing.

use std::ffi::{CStr, CString, c_char, c_int};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The GNU Readline declarations used, from `readline/readline.h` 8.x.
mod sys {
    use std::ffi::{c_char, c_int, c_ulong, c_void};

    pub type GetcFunction = unsafe extern "C" fn(*mut libc::FILE) -> c_int;
    pub type LineHandler = unsafe extern "C" fn(*mut c_char);

    /// `rl_readline_state` bits (`RL_STATE_*`), unchanged since 6.0.
    pub const STATE_READCMD: c_ulong = 0x0000008;
    /// Returned by an `rl_getc_function` for a read error while reading a
    /// command key (`READERR`).
    pub const READERR: c_int = -2;

    // Linked by build.rs, which checks the header is GNU Readline >= 8.0.
    unsafe extern "C" {
        pub static rl_gnu_readline_p: c_int;
        pub static rl_readline_version: c_int;
        pub static mut rl_readline_name: *const c_char;
        pub static mut rl_terminal_name: *const c_char;
        pub static mut rl_change_environment: c_int;
        pub static mut rl_catch_signals: c_int;
        pub static mut rl_catch_sigwinch: c_int;
        pub static mut rl_getc_function: Option<GetcFunction>;
        pub static mut rl_readline_state: c_ulong;
        pub static mut rl_outstream: *mut libc::FILE;

        pub fn rl_initialize() -> c_int;
        pub fn rl_parse_and_bind(line: *mut c_char) -> c_int;
        pub fn rl_reset_terminal(terminal_name: *const c_char) -> c_int;
        pub fn rl_reset_screen_size();
        pub fn rl_resize_terminal();
        pub fn rl_callback_handler_install(prompt: *const c_char, handler: LineHandler);
        pub fn rl_callback_read_char();
        pub fn rl_callback_handler_remove();
        pub fn rl_callback_sigcleanup();
        pub fn rl_free_line_state();
        pub fn rl_free(memory: *mut c_void);
        pub fn add_history(line: *const c_char);
    }
}

const MINIMUM_VERSION: c_int = 0x0800;
const NAME: &CStr = c"find-torrent";

/// How a prompt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// An accepted line, without its terminator.
    Line(Vec<u8>),
    /// End of input: Ctrl-D on an empty line, or the terminal closed.
    EndOfInput,
    /// SIGINT (Ctrl-C), or a termination signal whose previous handler
    /// returned instead of ending the process.
    Interrupted,
}

struct State {
    checked: bool,
    initialized: bool,
    /// Owns the string `rl_terminal_name` points at.
    terminal: Option<CString>,
    last_history: Option<Vec<u8>>,
}

static STATE: Mutex<State> = Mutex::new(State {
    checked: false,
    initialized: false,
    terminal: None,
    last_history: None,
});

/// Exclusive use of the process's Readline.
pub struct Readline {
    state: MutexGuard<'static, State>,
}

/// Take the process's Readline session, waiting for any other user.
///
/// Fails with `Unsupported` when the library loaded at run time is not GNU
/// Readline 8 or later.
pub fn lock() -> io::Result<Readline> {
    // Keep the constructor's object file in every link that uses Readline.
    std::hint::black_box(&SET_LOCALE);
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if !state.checked {
        // SAFETY: plain integers Readline defines and never writes after
        // load.
        let gnu = unsafe { sys::rl_gnu_readline_p };
        // SAFETY: as above.
        let version = unsafe { sys::rl_readline_version };
        if gnu != 1 || version < MINIMUM_VERSION {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("GNU Readline 8 or later is required, found version {version:#06x}"),
            ));
        }
        state.checked = true;
    }
    Ok(Readline { state })
}

impl Readline {
    /// Use `name`'s terminal capabilities (`"dumb"` for none) instead of
    /// `TERM`.
    pub fn set_terminal(&mut self, name: &str) -> io::Result<()> {
        if self.state.terminal.as_deref().and_then(|t| t.to_str().ok()) == Some(name) {
            return Ok(());
        }
        let name = c_string(name.as_bytes())?;
        // SAFETY: the pointer stays valid while `self.state.terminal` holds
        // it, which is until the next call here replaces both together.
        unsafe { (&raw mut sys::rl_terminal_name).write(name.as_ptr()) };
        if self.state.initialized {
            // SAFETY: Readline is initialized and `name` is a valid string.
            unsafe { sys::rl_reset_terminal(name.as_ptr()) };
        }
        self.state.terminal = Some(name);
        Ok(())
    }

    /// Apply one inputrc line, such as `set enable-bracketed-paste on` or
    /// `"\C-w": backward-kill-word`. The user's inputrc is read first.
    pub fn bind(&mut self, line: &str) -> io::Result<()> {
        self.initialize();
        let mut bytes = c_string(line.as_bytes())?.into_bytes_with_nul();
        // SAFETY: `rl_parse_and_bind` may write into the string; it is a
        // mutable, NUL-terminated buffer owned here.
        let status = unsafe { sys::rl_parse_and_bind(bytes.as_mut_ptr().cast()) };
        if status == 0 {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("readline rejected {line:?}"),
            ))
        }
    }

    /// Remember `line` for recall, unless it is empty or repeats the
    /// previous entry.
    pub fn add_history(&mut self, line: &[u8]) {
        if line.is_empty() || self.state.last_history.as_deref() == Some(line) {
            return;
        }
        let Ok(text) = CString::new(line) else { return };
        // SAFETY: Readline is initialized by `read_line`, which produced
        // any line worth remembering; `add_history` copies the string.
        unsafe { sys::add_history(text.as_ptr()) };
        self.state.last_history = Some(line.to_vec());
    }

    /// Show `prompt` and edit one line on the terminal at standard input.
    ///
    /// Escape sequences in `prompt` must be wrapped in `\x01`…`\x02` so
    /// Readline does not count them as columns. A termination signal
    /// (TERM, HUP, QUIT) restores the terminal and is then raised again
    /// under its previous disposition, which normally ends the process.
    pub fn read_line(&mut self, prompt: &[u8]) -> io::Result<Outcome> {
        let prompt = c_string(prompt)?;
        self.initialize();
        let wake = wake()?;
        Signals::reset(wake);
        ENDED.store(false, Ordering::SeqCst);
        SUFFIX_FED.store(0, Ordering::SeqCst);
        DONE.store(false, Ordering::SeqCst);
        LINE.store(ptr::null_mut(), Ordering::SeqCst);

        let handlers = Signals::install()?;
        // SAFETY: Readline is initialized; the prompt is copied by
        // Readline before install returns, and `on_line` never unwinds.
        unsafe {
            sys::rl_reset_screen_size();
        }
        // SAFETY: as above.
        unsafe { sys::rl_callback_handler_install(prompt.as_ptr(), on_line) };
        flush();
        let mut calls_after_end = 0;
        while !DONE.load(Ordering::SeqCst) {
            if ENDED.load(Ordering::SeqCst) {
                calls_after_end += 1;
                if calls_after_end > MAX_CALLS_AFTER_END {
                    // Readline's own cleanup for an interrupted line.
                    // SAFETY: the callback interface is installed.
                    unsafe { sys::rl_free_line_state() };
                    // SAFETY: as above.
                    unsafe { sys::rl_callback_sigcleanup() };
                    break;
                }
            }
            // SAFETY: a handler is installed, so Readline reads through
            // `getc` and reports through `on_line`.
            unsafe { sys::rl_callback_read_char() };
            flush();
        }
        // Restores the terminal settings saved at install. Removing an
        // already removed handler only clears Readline's callback state.
        // SAFETY: Readline is initialized.
        unsafe { sys::rl_callback_handler_remove() };
        flush();
        drop(handlers);

        let line = take_line();
        let pending = Signals::take();
        if let Some(signal) = pending.fatal {
            // The previous disposition is back; for the default one this
            // ends the process with the signal.
            // SAFETY: raising a signal has no memory-safety preconditions.
            unsafe { libc::raise(signal) };
            return Ok(Outcome::Interrupted);
        }
        if pending.interrupt {
            return Ok(Outcome::Interrupted);
        }
        Ok(line.map_or(Outcome::EndOfInput, Outcome::Line))
    }

    fn initialize(&mut self) {
        if self.state.initialized {
            return;
        }
        // SAFETY: these globals are read by Readline only inside calls made
        // under this lock; `NAME` is static and `getc` matches
        // `rl_getc_func_t`.
        unsafe {
            (&raw mut sys::rl_readline_name).write(NAME.as_ptr());
        }
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_change_environment).write(0) };
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_catch_signals).write(0) };
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_catch_sigwinch).write(0) };
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_getc_function).write(Some(getc)) };
        // Reads the inputrc and sets up the terminal description; the
        // terminal itself is not touched until a handler is installed.
        // SAFETY: called once, under the lock, after the settings above.
        unsafe { sys::rl_initialize() };
        self.state.initialized = true;
    }
}

fn c_string(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in text"))
}

fn flush() {
    // SAFETY: `rl_outstream` is Readline's output stream, set during
    // initialization and never closed.
    let stream = unsafe { (&raw const sys::rl_outstream).read() };
    if !stream.is_null() {
        // SAFETY: a valid, open `FILE*`.
        unsafe { libc::fflush(stream) };
    }
}

// ── Readline callbacks ────────────────────────────────────────────────────

/// Set by `on_line` once Readline finishes a line (`LINE` may be null for
/// end of input).
static DONE: AtomicBool = AtomicBool::new(false);
static LINE: AtomicPtr<c_char> = AtomicPtr::new(ptr::null_mut());
/// Input has ended (a signal, end of file, or a read error): `getc` now
/// only steers Readline back to its command loop and reports an error there.
static ENDED: AtomicBool = AtomicBool::new(false);
static SUFFIX_FED: AtomicUsize = AtomicUsize::new(0);
/// Bounds the calls needed to unwind Readline after input ends.
const MAX_CALLS_AFTER_END: usize = 16;
/// Bracketed-paste end marker. Readline 8.2's paste reader leaves its
/// buffer unterminated when a read fails mid-paste (fixed in 8.3), so an
/// ended paste is closed with this marker instead of an error.
const PASTE_END: &[u8] = b"\x1b[201~";

unsafe extern "C" fn on_line(line: *mut c_char) {
    LINE.store(line, Ordering::SeqCst);
    DONE.store(true, Ordering::SeqCst);
    // Without this Readline would print the prompt again for another line.
    // SAFETY: documented as callable from within the line handler.
    unsafe { sys::rl_callback_handler_remove() };
}

fn take_line() -> Option<Vec<u8>> {
    let line = LINE.swap(ptr::null_mut(), Ordering::SeqCst);
    if line.is_null() {
        return None;
    }
    // SAFETY: Readline passed a NUL-terminated string it allocated; it is
    // read once here and freed once with Readline's allocator.
    let bytes = unsafe { CStr::from_ptr(line) }.to_bytes().to_vec();
    // SAFETY: as above.
    unsafe { sys::rl_free(line.cast()) };
    Some(bytes)
}

/// Readline's `rl_getc_function`: one byte from the stream's descriptor,
/// waking for signals as well as input.
unsafe extern "C" fn getc(stream: *mut libc::FILE) -> c_int {
    // SAFETY: Readline passes its open input stream.
    let fd = unsafe { libc::fileno(stream) };
    loop {
        if ENDED.load(Ordering::SeqCst) {
            return after_end();
        }
        if Signals::take_resize() {
            // What Readline's own SIGWINCH handling does from its getc.
            // SAFETY: called on the Readline thread, inside a callback.
            unsafe { sys::rl_resize_terminal() };
        }
        if Signals::ending() {
            ENDED.store(true, Ordering::SeqCst);
            continue;
        }
        let Some(wake) = WAKE.get() else {
            ENDED.store(true, Ordering::SeqCst);
            continue;
        };
        let mut fds = [
            libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake.reader.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` is a valid array of two `pollfd`s.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if ready < 0 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                ENDED.store(true, Ordering::SeqCst);
            }
            continue;
        }
        if fds[1].revents != 0 {
            wake.drain();
            continue;
        }
        if fds[0].revents == 0 {
            continue;
        }
        let mut byte = 0u8;
        // SAFETY: reads at most one byte into `byte`.
        let read = unsafe { libc::read(fd, (&raw mut byte).cast(), 1) };
        match read {
            1 => return c_int::from(byte),
            0 => ENDED.store(true, Ordering::SeqCst),
            _ => match io::Error::last_os_error().kind() {
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => {}
                _ => ENDED.store(true, Ordering::SeqCst),
            },
        }
    }
}

/// What `getc` returns once input has ended: `READERR` while Readline reads
/// a command key, which finishes the line as end of input and restores its
/// state; inside a command (a paste, a key sequence) the paste end marker
/// and then `EOF`, which return Readline to its command loop.
fn after_end() -> c_int {
    // SAFETY: read on the Readline thread, which is the only writer.
    let state = unsafe { (&raw const sys::rl_readline_state).read() };
    if state & sys::STATE_READCMD != 0 {
        return sys::READERR;
    }
    let fed = SUFFIX_FED.fetch_add(1, Ordering::SeqCst);
    PASTE_END
        .get(fed)
        .map_or(libc::EOF, |&byte| c_int::from(byte))
}

// ── Signals ───────────────────────────────────────────────────────────────

const SIGNALS: [c_int; 5] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGWINCH,
];
const INTERRUPT: usize = 0;
const RESIZE: usize = 4;
static PENDING: [AtomicBool; SIGNALS.len()] = [const { AtomicBool::new(false) }; SIGNALS.len()];
/// The wake socket's write end, for the signal handler.
static WAKE_FD: AtomicI32 = AtomicI32::new(-1);
static WAKE: OnceLock<Wake> = OnceLock::new();

/// A connected socket pair, created once and never closed: the signal
/// handler writes a byte, `getc` polls the other end.
struct Wake {
    reader: UnixStream,
    writer: UnixStream,
}

impl Wake {
    fn drain(&self) {
        let mut buf = [0u8; 64];
        while matches!((&self.reader).read(&mut buf), Ok(n) if n > 0) {}
    }
}

fn wake() -> io::Result<&'static Wake> {
    if let Some(wake) = WAKE.get() {
        return Ok(wake);
    }
    // Created close-on-exec, as all of std's descriptors are.
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    writer.set_nonblocking(true)?;
    // Called under the session lock, so only one pair is ever made.
    let wake = WAKE.get_or_init(|| Wake { reader, writer });
    WAKE_FD.store(wake.writer.as_raw_fd(), Ordering::SeqCst);
    Ok(wake)
}

/// The async-signal-safe handler: an atomic store and a `write`, with
/// `errno` preserved for the interrupted code.
extern "C" fn on_signal(signal: c_int) {
    let errno = errno_location();
    // SAFETY: the calling thread's errno.
    let saved = unsafe { errno.read() };
    if let Some(index) = SIGNALS.iter().position(|&s| s == signal) {
        PENDING[index].store(true, Ordering::SeqCst);
    }
    let fd = WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: `write` is async-signal-safe; the descriptor is a
        // non-blocking socket that stays open for the process's life. A
        // full buffer already guarantees a wake-up.
        unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
    }
    // SAFETY: as above.
    unsafe { errno.write(saved) };
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn errno_location() -> *mut c_int {
    // SAFETY: always returns the calling thread's errno.
    unsafe { libc::__errno_location() }
}

#[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
fn errno_location() -> *mut c_int {
    // SAFETY: always returns the calling thread's errno.
    unsafe { libc::__error() }
}

struct Pending {
    fatal: Option<c_int>,
    interrupt: bool,
}

/// Prompt-time handlers; dropping restores the previous dispositions.
struct Signals {
    previous: Vec<(c_int, libc::sigaction)>,
}

impl Signals {
    /// Forget signals from before this prompt. Called before install, so
    /// nothing can arrive meanwhile.
    fn reset(wake: &Wake) {
        for flag in &PENDING {
            flag.store(false, Ordering::SeqCst);
        }
        wake.drain();
    }

    fn install() -> io::Result<Self> {
        let mut handlers = Self {
            previous: Vec::with_capacity(SIGNALS.len()),
        };
        for signal in SIGNALS {
            // SAFETY: an all-zero `sigaction` is a valid value to fill.
            let mut previous: libc::sigaction = unsafe { std::mem::zeroed() };
            // SAFETY: queries the current disposition into `previous`.
            if unsafe { libc::sigaction(signal, ptr::null(), &mut previous) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // Leave ignored signals ignored, as Readline does (nohup).
            if previous.sa_sigaction == libc::SIG_IGN {
                continue;
            }
            // SAFETY: as above.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = on_signal as extern "C" fn(c_int) as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            // SAFETY: initializes the mask in place.
            unsafe { libc::sigemptyset(&mut action.sa_mask) };
            // SAFETY: installs an async-signal-safe handler.
            if unsafe { libc::sigaction(signal, &action, ptr::null_mut()) } != 0 {
                return Err(io::Error::last_os_error());
            }
            handlers.previous.push((signal, previous));
        }
        Ok(handlers)
    }

    fn take_resize() -> bool {
        PENDING[RESIZE].swap(false, Ordering::SeqCst)
    }

    /// A signal that ends the prompt is pending.
    fn ending() -> bool {
        PENDING[..RESIZE]
            .iter()
            .any(|flag| flag.load(Ordering::SeqCst))
    }

    /// Pending signals, read after the handlers are gone so none is missed.
    fn take() -> Pending {
        let mut pending = Pending {
            fatal: None,
            interrupt: PENDING[INTERRUPT].swap(false, Ordering::SeqCst),
        };
        for (index, &signal) in SIGNALS.iter().enumerate().take(RESIZE).skip(1) {
            if PENDING[index].swap(false, Ordering::SeqCst) && pending.fatal.is_none() {
                pending.fatal = Some(signal);
            }
        }
        PENDING[RESIZE].store(false, Ordering::SeqCst);
        pending
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        for (signal, previous) in &self.previous {
            // SAFETY: restores a disposition `sigaction` reported earlier.
            unsafe { libc::sigaction(*signal, previous, ptr::null_mut()) };
        }
    }
}

// ── Locale ────────────────────────────────────────────────────────────────

/// Runs before `main`, while the process is single-threaded: Readline's
/// `setlocale(LC_CTYPE, …)` from `LC_ALL`, `LC_CTYPE`, or `LANG`, made once
/// so Readline's own calls during prompts find that locale already set.
/// `setlocale(LC_CTYPE, "")` reads the same variables in the same order.
extern "C" fn set_locale_before_main() {
    // SAFETY: no other thread exists yet; the argument is a static string.
    unsafe { libc::setlocale(libc::LC_CTYPE, c"".as_ptr()) };
}

#[used]
#[cfg_attr(
    target_vendor = "apple",
    unsafe(link_section = "__DATA,__mod_init_func")
)]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".init_array"))]
static SET_LOCALE: extern "C" fn() = set_locale_before_main;

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "READLINE_FFI_LOCALE_CHILD";

    fn current_ctype() -> String {
        // SAFETY: queries without changing; this test process does not call
        // setlocale concurrently.
        let name = unsafe { libc::setlocale(libc::LC_CTYPE, ptr::null()) };
        assert!(!name.is_null());
        // SAFETY: setlocale returned a valid string.
        unsafe { CStr::from_ptr(name) }
            .to_string_lossy()
            .into_owned()
    }

    /// The constructor ran before `main` in a fresh process.
    #[test]
    fn locale_is_taken_from_the_environment_before_main() {
        if let Some(expected) = std::env::var_os(CHILD) {
            assert_eq!(current_ctype(), expected.to_string_lossy());
            return;
        }
        let locale = if cfg!(target_vendor = "apple") {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        };
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "tests::locale_is_taken_from_the_environment_before_main",
                "--exact",
            ])
            .env_clear()
            .env("LC_ALL", locale)
            .env(CHILD, locale)
            .output()
            .unwrap();
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{report}");
        assert!(report.contains("1 passed"), "{report}");
    }

    #[test]
    fn the_linked_library_is_gnu_readline_8() {
        lock().unwrap();
    }
}
