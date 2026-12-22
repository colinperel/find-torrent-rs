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
use crate::wire::{MAX_LINE, Message, Relay, Request};
use std::ffi::{CStr, CString, c_int};
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// GNU Readline versions this child is written against.
const VERSIONS: std::ops::Range<c_int> = 0x0801..0x0900;
const NAME: &CStr = c"trova";
/// A macOS poll already waiting on a PTY with input queued can miss its
/// hangup until the next poll. Linux reports it even in that case.
const DISPLAY_WAIT_MS: c_int = if cfg!(target_os = "macos") { 250 } else { -1 };
const LOST: libc::c_short = libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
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
/// Signals that end the prompt, as Readline would for them.
const ENDING: [c_int; 5] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGALRM,
];
/// The ending signals and Ctrl-Z, which the child ignores and takes only
/// as the program relays them ([`Relay::Signal`]). A signal from the
/// keyboard reaches the program and the child alike; this way it acts
/// once, through the program, which always knows what ended its prompt.
/// A stop is the program's alone: the child only restores the terminal
/// for it.
const IGNORED: [c_int; 6] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGALRM,
    libc::SIGTSTP,
];
/// Every signal whose disposition the child sets: the ignored ones and
/// window changes, which it handles. The program blocks them while it
/// starts the child, which unblocks every signal once they are set (an
/// ignored one pending meanwhile is discarded), so none takes its default
/// action first. SIGTTIN and SIGTTOU keep their default action: reading or
/// setting the terminal from the background stops the job before the
/// terminal is touched.
pub(crate) const HANDLED: [c_int; 7] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGALRM,
    libc::SIGTSTP,
    libc::SIGWINCH,
];

/// Everything `getc` needs while Readline runs.
struct State {
    frames: Frames,
    parent: UnixStream,
    wake: &'static Wake,
    /// The window-change handler, kept for the life of the process.
    _resize: Option<Handler>,
    /// Standard output's window size last given to Readline.
    screen: Option<(u16, u16)>,
    /// The Readline loaded, as `rl_readline_version`.
    version: c_int,
    /// The prompt given to `readline`.
    prompt: CString,
    /// Readline is editing the line, rather than finishing a paste after
    /// it accepted one.
    editing: bool,
    /// Ending signals the program relayed that wait for an open paste to
    /// end.
    deferred: u64,
    /// A paste's end was read while editing, and the program has not yet
    /// been asked whether a stop is pending ([`State::ask_at_boundary`]).
    closed: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Readline's cleanup for a signal or lost input is running: [`deprep`]
/// then restores the terminal at once.
static CLEANING: AtomicBool = AtomicBool::new(false);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serve one prompt and exit.
pub(crate) fn run() -> ! {
    close_inherited();
    let code = match serve() {
        Ok(()) => 0,
        Err(_) => 1,
    };
    std::process::exit(code)
}

/// Close every descriptor beyond the standard three that the program left
/// open across `exec`, as far as the system lists them in `/dev/fd`: none
/// belongs to the prompt.
fn close_inherited() {
    let Ok(entries) = std::fs::read_dir("/dev/fd") else {
        return;
    };
    let inherited: Vec<c_int> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|&fd| fd > libc::STDERR_FILENO)
        .collect();
    for fd in inherited {
        // SAFETY: nothing in this process owns these descriptors yet; the
        // listing's own descriptor is closed already, so closing its
        // number again only fails.
        unsafe { libc::close(fd) };
    }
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
    let wake = os::wake()?;
    for signal in IGNORED {
        os::set(signal, libc::SIG_IGN)?;
    }
    let resize = Handler::install(libc::SIGWINCH, true)?;
    // Whatever the program's thread blocked, every signal now reaches its
    // handler or its default action.
    os::unblock_all()?;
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
        _resize: resize,
        screen: None,
        version,
        prompt: prompt.clone(),
        editing: true,
        deferred: 0,
        closed: false,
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
    // A signal the program receives from here on is its own to act on.
    let Some(mut state) = self::state().take() else {
        return Err(invalid());
    };

    let message = match line {
        None => Message::EndOfInput,
        Some(_) if !state.frames.permits_line() => Message::Refused,
        Some(line) if line.len() > MAX_LINE => Message::TooLong,
        Some(line) => Message::Line(line),
    };
    // An answer stands only if the user saw it echoed and the terminal
    // was restored. A paste drained during deprep may also have lost the
    // display while it held the terminal.
    let message = match message {
        Message::Line(_) | Message::Refused if output_failed() => Message::OutputFailed,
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
    // SAFETY: as above; `deprep` matches `rl_voidfunc_t`.
    unsafe { (&raw mut sys::rl_deprep_term_function).write(Some(deprep)) };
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
    /// Restore the terminal as Readline does for `signal` (or, with none,
    /// because the program is gone), and exit without an answer.
    fn end(&mut self, signal: Option<c_int>) -> ! {
        if signal == Some(libc::SIGINT) {
            // SAFETY: Readline is initialized.
            unsafe { sys::rl_free_line_state() };
        }
        clean_up(signal);
        // SAFETY: ends the process; output was flushed above.
        unsafe { libc::_exit(1) }
    }

    /// Take the program's next byte: an ending signal it relayed, or word
    /// that a stop is pending for it, which is taken at once unless a
    /// paste holds the terminal (its end then asks the program again).
    /// Anything else, or the socket's end, means the program is gone or
    /// broke the protocol, so no answer can be delivered: that ends at
    /// once, even inside a paste.
    fn heed_program(&mut self) {
        match self.next_relay() {
            Some(Relay::Signal(signal)) if ENDING.contains(&signal) => {
                self.deferred |= os::mask(&[signal]);
            }
            Some(Relay::Signal(libc::SIGTSTP)) => {
                if !self.in_paste() && !self.closed {
                    self.stop(false);
                }
            }
            _ => self.end(None),
        }
        self.act_when_no_paste();
    }

    /// A paste is open, or being read to its end after Readline accepted a
    /// line.
    fn in_paste(&self) -> bool {
        !self.editing || self.frames.open()
    }

    /// Act on the relayed ending signals, unless a paste is open or being
    /// read to its end after Readline accepted a line: the terminal then
    /// stays this prompt's until the paste's end delimiter is read (or
    /// input is lost), so none of the paste is left for whoever reads the
    /// terminal next, however long that takes. Signals still waiting when
    /// Readline returns are the program's: it has them too.
    fn act_when_no_paste(&mut self) {
        if self.in_paste() {
            return;
        }
        if let Some(signal) = ENDING.into_iter().find(|&s| os::is_set(self.deferred, s)) {
            self.end(Some(signal));
        }
    }

    /// A paste's end was read while editing: before reading on, ask the
    /// program whether a stop is pending, which a paste held back. If so,
    /// stop now, and the line the paste interrupted is no answer. An ending
    /// signal relayed meanwhile comes first, as one relayed during the
    /// paste does.
    fn ask_at_boundary(&mut self) {
        self.tell(&Message::Boundary);
        loop {
            match self.next_relay() {
                Some(Relay::Boundary(stop)) => {
                    self.act_when_no_paste();
                    if stop {
                        self.stop(true);
                    }
                    return;
                }
                // Word of a stop sent before the program read the question,
                // which its answer covers.
                Some(Relay::Signal(libc::SIGTSTP)) => {}
                Some(Relay::Signal(signal)) if ENDING.contains(&signal) => {
                    self.deferred |= os::mask(&[signal]);
                }
                _ => self.end(None),
            }
        }
    }

    /// The program's next byte, read once the socket is readable; `None`
    /// at its end, on an error, or for a byte that is no relay.
    fn next_relay(&mut self) -> Option<Relay> {
        let mut byte = [0u8];
        loop {
            match self.parent.read(&mut byte) {
                Ok(1) => return Relay::from_byte(byte[0]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                _ => return None,
            }
        }
    }

    /// Input or display lost: restore the terminal, report the loss, and
    /// exit. Readline never sees EOF, which some 8.2 releases mishandle
    /// inside a paste.
    fn lose_terminal(&mut self, message: Message) -> ! {
        clean_up(None);
        let _ = message.write(&mut self.parent);
        // SAFETY: ends the process; output was flushed above.
        unsafe { libc::_exit(0) }
    }

    /// A stop, outside any paste: restore the terminal as Readline does
    /// for a signal, have the program take the stop, and take the terminal
    /// back once it says the job continued. When a paste `held` the stop
    /// back, the line it interrupted is no longer answered
    /// ([`Frames::forfeit`]).
    fn stop(&mut self, held: bool) {
        if held {
            self.frames.forfeit();
        }
        clean_up(Some(libc::SIGTSTP));
        self.tell(&Message::Stopping);
        self.await_continue();
        // Readline takes the terminal again; from the background, SIGTTOU
        // stops the job first, until it is in the foreground.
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

    /// Wait for [`Relay::Continue`] from the program, ending meanwhile as
    /// an ending signal or the program's exit requires. Word of a stop
    /// meanwhile is this same stop.
    fn await_continue(&mut self) {
        loop {
            match self.next_relay() {
                Some(Relay::Continue) => return,
                Some(Relay::Signal(libc::SIGTSTP)) => {}
                Some(Relay::Signal(signal)) if ENDING.contains(&signal) => self.end(Some(signal)),
                _ => self.end(None),
            }
        }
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
        let input = unsafe { (&raw const sys::rl_instream).read() };
        // SAFETY: as above.
        let output = unsafe { (&raw const sys::rl_outstream).read() };
        // SAFETY: as above.
        unsafe { (&raw mut sys::rl_instream).write(output) };
        // SAFETY: a plain integer only Readline writes, on this thread.
        let state = unsafe { (&raw const sys::rl_readline_state).read() };
        if self.version < 0x0802 && state & sys::STATE_TERMPREPPED != 0 {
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
        let display = unsafe { (&raw const sys::rl_display_prompt).read() };
        // SAFETY: as above.
        let showing_prompt = display == unsafe { (&raw const sys::rl_prompt).read() };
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

    /// The next byte of input, acting on signals and the program while
    /// waiting for it.
    fn next_byte(&mut self) -> u8 {
        loop {
            self.act_when_no_paste();
            if self.closed {
                self.closed = false;
                self.ask_at_boundary();
                continue;
            }
            if self.editing {
                self.sync_screen();
            }
            let mut fds = [
                os::pollfd(libc::STDIN_FILENO),
                os::pollfd(self.parent.as_raw_fd()),
                os::pollfd(self.wake.fd()),
                libc::pollfd {
                    fd: libc::STDOUT_FILENO,
                    // macOS ignores an empty interest mask. Don't watch for
                    // ordinary reads or writes: either could spin forever.
                    events: libc::POLLHUP | libc::POLLERR,
                    revents: 0,
                },
            ];
            // Display failure, like a signal, must not leave an open paste
            // for the next reader. Watch it again once the paste ends.
            let in_paste = self.in_paste();
            let failed = !in_paste && output_failed();
            match poll_prompt(&mut fds, in_paste, failed) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => self.lose_terminal(Message::EndOfInput),
            }
            if fds[2].revents != 0 {
                self.wake.drain();
                continue;
            }
            if fds[1].revents != 0 {
                self.heed_program();
                continue;
            }
            if fds[0].revents & LOST != 0 {
                self.lose_terminal(Message::EndOfInput);
            }
            if failed || fds[3].revents & LOST != 0 {
                self.lose_terminal(Message::OutputFailed);
            }
            if fds[0].revents == 0 {
                continue;
            }
            let mut byte = 0u8;
            // SAFETY: reads at most one byte into `byte`.
            let read = unsafe { libc::read(libc::STDIN_FILENO, (&raw mut byte).cast(), 1) };
            match read {
                1 => return byte,
                0 => self.lose_terminal(Message::EndOfInput),
                _ => {
                    let error = io::Error::last_os_error();
                    if !matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) {
                        self.lose_terminal(Message::EndOfInput);
                    }
                }
            }
        }
    }

    /// Track `byte`, about to be consumed, for pastes, telling the program
    /// when one opens or closes. A paste's end read while editing asks the
    /// program about stops before the next byte is read.
    fn account(&mut self, byte: u8) {
        if self.frames.feed(byte) {
            let message = if self.frames.open() {
                Message::FrameOpened
            } else {
                self.closed = self.editing;
                Message::FrameClosed
            };
            self.tell(&message);
        }
    }

    /// Read and discard the rest of an open paste, through its end
    /// delimiter and no further.
    fn finish_paste(&mut self) {
        self.editing = false;
        while self.frames.open() {
            let byte = self.next_byte();
            self.account(byte);
        }
    }
}

/// Watch input, the program, the signal wake-up, and (outside pastes)
/// the display. On output failure still check for EOF on a shared tty.
fn poll_prompt(fds: &mut [libc::pollfd; 4], in_paste: bool, failed: bool) -> io::Result<bool> {
    let (watched, timeout) = if in_paste {
        (3, -1)
    } else if failed {
        (4, 0)
    } else {
        (4, DISPLAY_WAIT_MS)
    };
    if !os::poll_for(&mut fds[..watched], timeout)? {
        return Ok(false);
    }
    #[cfg(target_os = "macos")]
    {
        // macOS poll reports POLLNVAL even on a live /dev/tty. Select
        // understands the input alias and still wakes for relays and
        // signals. Check the display again before consuming any input.
        let input_alias = fds[0].revents & libc::POLLNVAL != 0;
        let display_alias = fds[3].revents & libc::POLLNVAL != 0;
        if input_alias {
            if !os::select_readable(&mut fds[..3], timeout)? {
                return Ok(false);
            }
            if !in_paste && !display_alias && !os::poll_for(&mut fds[3..], 0)? {
                return Ok(false);
            }
        } else if display_alias && !os::poll_for(&mut fds[..3], timeout)? {
            // Leave the unsupported display out of the blocking wait
            // rather than spinning on POLLNVAL.
            return Ok(false);
        }
        if display_alias {
            // A zero-byte write detects a hangup on the alias even when
            // isatty and TIOCGWINSZ still succeed after the master closes.
            // SAFETY: no bytes are read from the static buffer.
            if unsafe { libc::write(libc::STDOUT_FILENO, b"".as_ptr().cast(), 0) } == 0 {
                fds[3].revents &= !libc::POLLNVAL;
            } else if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                return Ok(false);
            }
        }
        // A shared tty can hang up between the input timeout and the
        // display probe. Recheck quiet input before deciding which end
        // was lost, without waiting for a key on a separate terminal.
        let display_lost = failed || fds[3].revents & LOST != 0;
        if display_lost && fds[0].revents == 0 && !os::select_readable(&mut fds[..1], 0)? {
            return Ok(false);
        }
        // Select reports EOF as readability, and poll can report only
        // POLLIN if a key arrived just before hangup. Distinguish shared
        // EOF from queued input without reading a key.
        if display_lost && fds[0].revents & libc::POLLIN != 0 {
            let mut queued: c_int = 0;
            // SAFETY: FIONREAD writes one int into `queued`.
            if unsafe { libc::ioctl(libc::STDIN_FILENO, libc::FIONREAD, &mut queued) } != 0
                || queued == 0
            {
                fds[0].revents |= libc::POLLHUP;
            }
        }
    }
    Ok(true)
}

/// Readline's own cleanup for `signal`: echo it, move below the line,
/// restore the terminal. SIGTTOU stays blocked meanwhile, so restoring from
/// the background cannot stop the process.
fn clean_up(signal: Option<c_int>) {
    let restore = || {
        if let Some(signal) = signal {
            // SAFETY: Readline is initialized.
            unsafe { sys::rl_echo_signal_char(signal) };
        }
        CLEANING.store(true, Ordering::SeqCst);
        // SAFETY: Readline is initialized.
        unsafe { sys::rl_cleanup_after_signal() };
        CLEANING.store(false, Ordering::SeqCst);
        output_failed();
    };
    if os::blocking(&[libc::SIGTTOU], restore).is_err() {
        restore();
    }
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
    let byte = state.next_byte();
    state.account(byte);
    c_int::from(byte)
}

/// Readline's terminal reset, run as `readline` returns and by its cleanup
/// for a signal. When `readline` returns inside a paste (a pasted newline
/// that Readline, in a mode reading pastes as keys, took as Enter), the
/// rest of the paste is read and discarded first, with the terminal still
/// in Readline's modes, so none of it reaches whatever reads the terminal
/// next; input after the paste's end stays queued. Then Readline's own
/// reset runs.
unsafe extern "C" fn deprep() {
    if !CLEANING.load(Ordering::SeqCst)
        && let Some(state) = state().as_mut()
    {
        state.finish_paste();
    }
    // SAFETY: Readline's own reset, which this hook stands in front of.
    unsafe { sys::rl_deprep_terminal() };
}
