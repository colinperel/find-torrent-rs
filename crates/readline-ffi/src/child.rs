//! The prompt child: one line of GNU Readline in a fresh process.
//!
//! The program starts this binary again with [`crate::CHILD_ARGUMENT`],
//! standard input and output on the terminal, and standard error on a
//! socket to itself. The child reads one [`Request`], edits one line, and
//! answers with one final [`Message`] only after Readline has restored the
//! terminal and every byte of output was written.

use crate::frame::Frames;
use crate::os::{self, Handler, Wake};
use crate::sys;
use crate::wire::{MAX_LINE, Message, Request};
use std::ffi::{CStr, CString, c_int};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// GNU Readline versions this child is written against.
const VERSIONS: std::ops::Range<c_int> = 0x0801..0x0900;
const NAME: &CStr = c"find-torrent";
/// Readline settings applied after its defaults (the user's inputrc is
/// never read: the program sets `INPUTRC=/dev/null`). They pin the answers
/// the reference gives for these keys: the terminal's own erase characters
/// are not bound over them, Ctrl-W stops at punctuation, Ctrl-U clears the
/// whole line, Tab inserts itself, and Delete works even without terminal
/// capabilities.
const SETTINGS: [&CStr; 5] = [
    c"set bind-tty-special-chars off",
    c"set disable-completion on",
    c"\"\\C-w\": backward-kill-word",
    c"\"\\C-u\": kill-whole-line",
    c"\"\\e[3~\": delete-char",
];
/// Signals Readline would catch itself, handled here instead so a signal
/// arriving just before the wait for input still wakes it.
const ENDING: [c_int; 5] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGALRM,
];
const STOPPING: [c_int; 3] = [libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU];

/// Everything `getc` needs while Readline runs.
struct State {
    frames: Frames,
    parent: UnixStream,
    wake: Wake,
    handlers: Vec<(c_int, Handler)>,
    /// Standard output's window size last given to Readline.
    screen: Option<(u16, u16)>,
    /// The Readline loaded, as `rl_readline_version`.
    version: c_int,
    /// The prompt given to `readline`.
    prompt: CString,
    /// Reading the terminal failed.
    input_failed: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serve one prompt and exit.
pub(crate) fn run() -> ! {
    let code = match serve() {
        Ok(()) => 0,
        Err(_) => 1,
    };
    std::process::exit(code)
}

fn serve() -> io::Result<()> {
    let mut parent = take_parent()?;
    let request = Request::read(&mut parent)?;
    // SAFETY: plain integers Readline defines and never writes after load.
    let (gnu, version) = unsafe { (sys::rl_gnu_readline_p, sys::rl_readline_version) };
    if gnu != 1 || !VERSIONS.contains(&version) {
        let version = u32::try_from(version).unwrap_or(0);
        return Message::Unsupported(version).write(&mut parent);
    }
    let prompt = CString::new(request.prompt).map_err(|_| invalid())?;
    let terminal =
        CString::new(request.terminal.as_deref().unwrap_or("dumb")).map_err(|_| invalid())?;

    // This process exists only for the prompt, so its locale is set from
    // the environment the program passed.
    // SAFETY: single-threaded; the string is static.
    unsafe { libc::setlocale(libc::LC_CTYPE, c"".as_ptr()) };
    let wake = Wake::new()?;
    let mut handlers = Vec::new();
    for signal in ENDING.into_iter().chain(STOPPING).chain([libc::SIGWINCH]) {
        if let Some(handler) = Handler::install(signal, true)? {
            handlers.push((signal, handler));
        }
    }
    configure(&terminal, request.paste, version);
    for entry in &request.history {
        if let Ok(entry) = CString::new(entry.as_slice()) {
            // SAFETY: Readline is initialized; it copies the string.
            unsafe { sys::add_history(entry.as_ptr()) };
        }
    }
    let mut state = State {
        frames: Frames::new(request.frame_open),
        parent,
        wake,
        handlers,
        screen: None,
        version,
        prompt: prompt.clone(),
        input_failed: false,
    };
    // Readline sized itself from standard input; use standard output's
    // window, where it draws. Nothing is drawn yet.
    state.sync_screen();
    *self::state() = Some(state);

    // SAFETY: Readline is initialized; `prompt` outlives the call, which
    // reads only through `getc`.
    let line = unsafe { sys::readline(prompt.as_ptr()) };
    let line = (!line.is_null()).then(|| {
        // SAFETY: Readline returned a NUL-terminated string it allocated.
        let bytes = unsafe { CStr::from_ptr(line) }.to_bytes().to_vec();
        // SAFETY: released once, with Readline's own allocator.
        unsafe { sys::rl_free(line.cast()) };
        bytes
    });
    let Some(mut state) = self::state().take() else {
        return Err(invalid());
    };
    // A signal that arrived after the last key still ends the process
    // before any answer.
    state.handle(os::take_pending() & !stopping_mask());

    let message = match line {
        None => Message::EndOfInput,
        Some(_) if state.input_failed => Message::EndOfInput,
        Some(_) if !state.frames.permits_line() => Message::Refused,
        Some(line) if line.len() > MAX_LINE => Message::TooLong,
        Some(line) => Message::Line(line),
    };
    // An answer stands only if the user saw it echoed and the terminal
    // was restored; anything else has no answer to withhold.
    let message = match message {
        Message::Line(_) if output_failed() => Message::OutputFailed,
        message => message,
    };
    message.write(&mut state.parent)
}

/// The socket the program passed as standard error, moved off it; standard
/// error then joins standard output, where Readline's bell and messages
/// belong.
fn take_parent() -> io::Result<UnixStream> {
    let mut status = MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `status` is a writable stat buffer.
    if unsafe { libc::fstat(libc::STDERR_FILENO, status.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstat filled it in.
    let status = unsafe { status.assume_init() };
    if status.st_mode & libc::S_IFMT != libc::S_IFSOCK {
        return Err(invalid());
    }
    // SAFETY: duplicating a descriptor this process owns.
    let fd = unsafe { libc::fcntl(libc::STDERR_FILENO, libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor owned by nothing else.
    let parent = UnixStream::from(unsafe { OwnedFd::from_raw_fd(fd) });
    // SAFETY: replaces descriptor 2, whose socket now lives at `fd`.
    if unsafe { libc::dup2(libc::STDOUT_FILENO, libc::STDERR_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(parent)
}

fn configure(terminal: &CStr, paste: bool, version: c_int) {
    // SAFETY: single-threaded, before Readline runs; the strings are
    // static or outlive the process's use of Readline (`terminal` lives
    // until `serve` returns, after `readline`).
    unsafe { (&raw mut sys::rl_readline_name).write(NAME.as_ptr()) };
    // SAFETY: as above.
    unsafe { (&raw mut sys::rl_terminal_name).write(terminal.as_ptr()) };
    // SAFETY: as above.
    unsafe { (&raw mut sys::rl_change_environment).write(0) };
    // SAFETY: as above.
    unsafe { (&raw mut sys::rl_catch_signals).write(0) };
    // SAFETY: as above.
    unsafe { (&raw mut sys::rl_catch_sigwinch).write(0) };
    // SAFETY: as above; `getc` matches `rl_getc_func_t`.
    unsafe { (&raw mut sys::rl_getc_function).write(Some(getc)) };
    // SAFETY: as above.
    unsafe { sys::rl_initialize() };
    let paste = if paste {
        c"set enable-bracketed-paste on"
    } else {
        c"set enable-bracketed-paste off"
    };
    // Turning paste on also highlights pasted text (8.2 names the setting;
    // 8.1 has no setting to name).
    let region = (version >= 0x0802).then_some(c"set enable-active-region off");
    for setting in SETTINGS.into_iter().chain([paste]).chain(region) {
        let mut line = setting.to_bytes_with_nul().to_vec();
        // SAFETY: a mutable, NUL-terminated buffer Readline may write into.
        unsafe { sys::rl_parse_and_bind(line.as_mut_ptr().cast()) };
    }
}

fn stopping_mask() -> u64 {
    STOPPING
        .into_iter()
        .chain([libc::SIGWINCH])
        .filter_map(|signal| u32::try_from(signal).ok())
        .fold(0, |mask, bit| mask | 1u64.checked_shl(bit).unwrap_or(0))
}

/// Flush Readline's output; whether anything it wrote failed.
fn output_failed() -> bool {
    // SAFETY: Readline's output stream, set at initialization, never closed.
    let stream = unsafe { (&raw const sys::rl_outstream).read() };
    if stream.is_null() {
        return true;
    }
    // SAFETY: a valid, open `FILE*`.
    let flushed = unsafe { libc::fflush(stream) } == 0;
    // SAFETY: as above.
    !flushed || unsafe { libc::ferror(stream) } != 0
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl State {
    /// Act on signals received: end the process, or stop and resume.
    fn handle(&mut self, pending: u64) {
        if let Some(signal) = ENDING.into_iter().find(|&s| os::is_set(pending, s)) {
            self.end(Some(signal));
        }
        for signal in STOPPING {
            if os::is_set(pending, signal) {
                self.stop(signal);
            }
        }
    }

    /// Restore the terminal as Readline does for a signal, then end by
    /// `signal` (or exit when the program is gone).
    fn end(&mut self, signal: Option<c_int>) -> ! {
        if signal == Some(libc::SIGINT) {
            // SAFETY: Readline is initialized.
            unsafe { sys::rl_free_line_state() };
        }
        clean_up(signal);
        self.handlers.clear();
        if let Some(signal) = signal {
            // SAFETY: the previous (default) disposition is back, so this
            // ends the process with the signal.
            unsafe { libc::raise(signal) };
        }
        // SAFETY: ends the process; output was flushed above.
        unsafe { libc::_exit(1) }
    }

    /// Restore the terminal, stop with `signal` as its default action
    /// does, and take the terminal back when continued.
    fn stop(&mut self, signal: c_int) {
        clean_up(Some(signal));
        let raise = || {
            // SAFETY: raising a signal has no memory-safety preconditions.
            unsafe { libc::raise(signal) };
        };
        match self.handlers.iter().find(|(s, _)| *s == signal) {
            Some((_, handler)) => handler.suspended(raise),
            None => raise(),
        }
        // SAFETY: Readline is initialized and its terminal was cleaned up.
        unsafe { sys::rl_reset_after_signal() };
        // Draw the line again below whatever the shell printed meanwhile
        // (a resize redraws it already).
        if !self.sync_screen() {
            // SAFETY: as above.
            unsafe { sys::rl_forced_update_display() };
        }
        output_failed();
    }

    /// Give Readline standard output's window size when it changed, which
    /// redraws the line; whether it did. Readline sizes from `rl_instream`,
    /// so that points at standard output meanwhile.
    fn sync_screen(&mut self) -> bool {
        let size = stdout_size();
        if size.is_none() || size == self.screen {
            return false;
        }
        self.screen = size;
        // SAFETY: single-threaded Readline use; both are Readline's valid
        // streams, and `rl_instream` is put back before Readline reads.
        let (input, output) = unsafe { (sys::rl_instream, sys::rl_outstream) };
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_instream).write(output) };
        // SAFETY: a plain integer only Readline writes, on this thread.
        let prepped = unsafe { sys::rl_readline_state } & sys::STATE_TERMPREPPED != 0;
        if self.version < 0x0802 && prepped {
            self.redraw_like_8_2();
        }
        // SAFETY: as above.
        unsafe { sys::rl_resize_terminal() };
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_instream).write(input) };
        true
    }

    /// 8.1's redraw after a resize lays out a prompt wider than the new
    /// screen with the line breaks of the old one, and clears only the
    /// line's last row (8.2's CHANGES, item j). Before its redraw, 8.2
    /// clears every row of the line and expands the prompt again for the
    /// new size; do the same here through the public interface: size, set
    /// the same prompt (which expands it), and clear the line's rows. 8.1's
    /// `rl_resize_terminal` then redraws whether or not the size changed.
    /// While Readline shows a message in the prompt's place (incremental
    /// search), the message is left alone. Only while Readline has the
    /// terminal, so its line is on the screen.
    fn redraw_like_8_2(&self) {
        // SAFETY: single-threaded Readline use, from `getc` or after a
        // stop, outside Readline's redisplay; both pointers are only
        // compared.
        let showing_prompt = unsafe { sys::rl_display_prompt == sys::rl_prompt };
        // SAFETY: as above; `rl_instream` is standard output meanwhile.
        unsafe { sys::rl_reset_screen_size() };
        if showing_prompt {
            // SAFETY: as above; Readline copies the prompt, which is the
            // one `readline` was given.
            unsafe { sys::rl_set_prompt(self.prompt.as_ptr()) };
        }
        // SAFETY: as above.
        unsafe { sys::rl_clear_visible_line() };
    }

    fn tell(&mut self, message: &Message) {
        if message.write(&mut self.parent).is_err() {
            self.end(None);
        }
    }
}

/// Readline's own cleanup for `signal`: echo it, move below the line,
/// restore the terminal. SIGTTOU stays blocked meanwhile, so restoring from
/// the background cannot stop the process.
fn clean_up(signal: Option<c_int>) {
    let mut block = MaybeUninit::<libc::sigset_t>::zeroed();
    let mut previous = MaybeUninit::<libc::sigset_t>::zeroed();
    // SAFETY: `block` is a writable sigset_t.
    unsafe { libc::sigemptyset(block.as_mut_ptr()) };
    // SAFETY: as above.
    unsafe { libc::sigaddset(block.as_mut_ptr(), libc::SIGTTOU) };
    // SAFETY: both sets are valid for the call.
    unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, block.as_ptr(), previous.as_mut_ptr()) };
    if let Some(signal) = signal {
        // SAFETY: Readline is initialized.
        unsafe { sys::rl_echo_signal_char(signal) };
    }
    // SAFETY: Readline is initialized.
    unsafe { sys::rl_cleanup_after_signal() };
    output_failed();
    // SAFETY: `previous` was filled in above.
    unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, previous.as_ptr(), ptr::null_mut()) };
}

fn stdout_size() -> Option<(u16, u16)> {
    let mut size = MaybeUninit::<libc::winsize>::zeroed();
    // SAFETY: TIOCGWINSZ writes a winsize into `size`.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, size.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: filled in above.
    let size = unsafe { size.assume_init() };
    Some((size.ws_row, size.ws_col))
}

/// Readline's input: one byte at a time from standard input, so nothing
/// after the line is consumed, while watching for signals and the program.
unsafe extern "C" fn getc(_stream: *mut libc::FILE) -> c_int {
    let mut guard = state();
    let Some(state) = guard.as_mut() else {
        return libc::EOF;
    };
    loop {
        state.handle(os::take_pending());
        state.sync_screen();
        let mut fds = [
            os::pollfd(libc::STDIN_FILENO),
            os::pollfd(state.parent.as_raw_fd()),
            os::pollfd(state.wake.fd()),
        ];
        match os::poll(&mut fds) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return state.read_failed(),
        }
        if fds[2].revents != 0 {
            state.wake.drain();
            continue;
        }
        if fds[1].revents != 0 {
            // The program is gone (or broke the protocol): no answer can be
            // delivered.
            state.end(None);
        }
        if fds[0].revents == 0 {
            continue;
        }
        let mut byte = 0u8;
        // SAFETY: reads at most one byte into `byte`.
        let read = unsafe { libc::read(libc::STDIN_FILENO, (&raw mut byte).cast(), 1) };
        match read {
            1 => {
                if state.frames.feed(byte) {
                    let message = if state.frames.open() {
                        Message::FrameOpened
                    } else {
                        Message::FrameClosed
                    };
                    state.tell(&message);
                }
                return c_int::from(byte);
            }
            0 => return libc::EOF,
            _ => {
                let error = io::Error::last_os_error();
                if !matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) {
                    return state.read_failed();
                }
            }
        }
    }
}

impl State {
    fn read_failed(&mut self) -> c_int {
        self.input_failed = true;
        // SAFETY: a plain integer Readline updates only on this thread.
        let reading_key = unsafe { sys::rl_readline_state } & sys::STATE_READCMD != 0;
        if reading_key { sys::READERR } else { libc::EOF }
    }
}
