//! The program's side: start a prompt child, relay signals to it, and
//! take its answer.

use crate::os::{self, Handler, StopNotice, Wake};
use crate::standalone::{Ask, Holder, Stop};
use crate::wire::{MAX_LINE, Message, Relay, Request};
use std::ffi::c_int;
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Signals sent to the program that end a prompt: relayed to the child,
/// which restores the terminal and exits. The child ignores them from
/// anywhere else, the keyboard included, so each acts once, here.
const RELAYED: [c_int; 5] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGALRM,
];
/// Ending signals delivered again to this process after a prompt, in the
/// order the kernel delivers pending signals (lowest number first). SIGINT
/// is not: it makes the prompt return `Interrupted`.
const REPLAYED: [c_int; 4] = [libc::SIGHUP, libc::SIGQUIT, libc::SIGALRM, libc::SIGTERM];
/// Variables the child may see: the character locale and where terminal
/// descriptions live. Nothing else, so no credentials or settings.
const ENVIRONMENT: [&str; 5] = ["LANG", "LC_ALL", "LC_CTYPE", "TERMINFO", "TERMINFO_DIRS"];
const MAX_HISTORY: usize = 1000;

/// One prompt at a time per process: the signal dispositions it borrows
/// are process-wide.
static PROMPT: Mutex<()> = Mutex::new(());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Line editing for a standalone program, made by [`crate::standalone()`];
/// see the crate documentation.
pub struct Editor {
    program: PathBuf,
    session: Mutex<Session>,
    holder: Holder,
}

#[derive(Default)]
struct Session {
    /// Accepted lines, oldest first.
    history: Vec<Vec<u8>>,
    /// A prompt ended inside a paste whose end was not read.
    frame_open: bool,
}

impl Editor {
    pub(crate) fn new(program: PathBuf, holder: Holder) -> Self {
        Self {
            program,
            session: Mutex::new(Session::default()),
            holder,
        }
    }

    /// Show `prompt` and edit one line on the terminal of standard input
    /// and output; `None` at end of input.
    ///
    /// `terminal` names the terminal type for cursor movement (`None` for
    /// a dumb terminal); `paste` asks the terminal to mark pastes.
    ///
    /// While the prompt is open, this replaces the dispositions of SIGINT,
    /// SIGTERM, SIGHUP, SIGQUIT, and SIGALRM (unless ignored) and restores
    /// them before returning; signal masks and SIGCHLD are left alone, and
    /// the prompt's own process is waited for only once it has exited.
    /// SIGINT, from the keyboard or sent to this process, ends the prompt
    /// with `io::ErrorKind::Interrupted`. Inside a bracketed paste, this
    /// and every signal below wait until the paste's end delimiter is read,
    /// so this returns with none of the paste left unread. What this
    /// process ignores, or blocks on every thread, does not end the prompt:
    /// only signals it receives are relayed to the prompt's process, which
    /// ignores all others. SIGTERM, SIGHUP, SIGQUIT, or SIGALRM sent to
    /// this process ends the prompt, restores the terminal, and is sent to
    /// this process again under the previous disposition, which by default
    /// ends it; if it returns, so does this, with `Interrupted`.
    ///
    /// Ctrl-Z, or SIGTSTP sent to this process, stays pending in the kernel
    /// until the prompt has restored the terminal (and any paste has
    /// ended); then the stop is let through under this process's own
    /// disposition, on the thread [`crate::standalone()`] keeps for it, and
    /// once continued the prompt takes the terminal back. A SIGCONT before
    /// then withdraws it, as the kernel does for any pending stop. A stop
    /// this process blocks stays pending for it after the prompt.
    pub fn read_line(
        &self,
        prompt: &str,
        terminal: Option<&str>,
        paste: bool,
    ) -> io::Result<Option<Vec<u8>>> {
        let mut session = lock(&self.session);
        let request = Request {
            prompt: marked(prompt).into_bytes(),
            terminal: terminal.map(str::to_owned),
            paste,
            frame_open: session.frame_open,
            history: session.history.clone(),
        }
        .encode()?;
        let ended = {
            let _prompt = lock(&PROMPT);
            run(&self.program, &self.holder, request, paste)?
        };
        if let Some(open) = ended.frame_open {
            session.frame_open = open;
        }
        // The terminal is restored and this process's dispositions are back:
        // deliver what arrived for it during the prompt, as it would have.
        let mut ending = false;
        for signal in REPLAYED {
            if os::is_set(ended.signals, signal) {
                os::replay(signal);
                ending = true;
            }
        }
        if ending || os::is_set(ended.signals, libc::SIGINT) {
            return Err(interrupted());
        }
        match ended.reply {
            Some(Message::Line(line)) => {
                if !line.is_empty() && session.history.last() != Some(&line) {
                    if session.history.len() == MAX_HISTORY {
                        session.history.remove(0);
                    }
                    session.history.push(line.clone());
                }
                Ok(Some(line))
            }
            Some(Message::EndOfInput | Message::Refused) => Ok(None),
            Some(Message::OutputFailed) => Err(io::Error::other(
                "writing to the terminal failed; the answer was not accepted",
            )),
            Some(Message::TooLong) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the answer is longer than {MAX_LINE} bytes"),
            )),
            Some(Message::Unsupported(version)) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "GNU Readline 8.1 or a later 8.x is required, found {}.{}",
                    version >> 8,
                    version & 0xff
                ),
            )),
            Some(
                Message::FrameOpened | Message::FrameClosed | Message::Stopping | Message::Boundary,
            )
            | None => Err(io::Error::other(match ended.status {
                Some(status) => format!("the prompt ended without an answer ({status})"),
                None => "the prompt ended without an answer".to_owned(),
            })),
        }
    }
}

fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "interrupted")
}

/// Wrap each escape sequence in Readline's `\x01`…`\x02` markers, so the
/// prompt's width counts only visible characters.
fn marked(prompt: &str) -> String {
    let mut marked = String::with_capacity(prompt.len() + 8);
    let mut in_escape = false;
    for c in prompt.chars() {
        if c == '\x1b' && !in_escape {
            marked.push('\x01');
            in_escape = true;
        }
        marked.push(c);
        // Prompts carry only SGR sequences, which end in `m`.
        if in_escape && c == 'm' {
            marked.push('\x02');
            in_escape = false;
        }
    }
    if in_escape {
        marked.push('\x02');
    }
    marked
}

/// How a prompt child ended.
struct Ended {
    /// `None` when its status was discarded (SIGCHLD ignored).
    status: Option<ExitStatus>,
    /// Its final message, if it sent one.
    reply: Option<Message>,
    /// Whether a paste was open when it last said.
    frame_open: Option<bool>,
    /// Signals this process received meanwhile and has not acted on.
    signals: u64,
}

/// Run one prompt child to its end. Messages are read while waiting, so a
/// large answer never blocks the child. The child's exit is noticed when
/// its socket closes, which needs no signal, so neither a signal mask nor
/// SIGCHLD's disposition can strand the wait. Stops stay pending in the
/// kernel meanwhile, and the holder lets one through only once the
/// terminal is restored: when the child asks, or when it has ended.
fn run(program: &PathBuf, holder: &Holder, request: Vec<u8>, paste: bool) -> io::Result<Ended> {
    let (socket, theirs) = UnixStream::pair()?;
    socket.set_nonblocking(true)?;
    no_sigpipe(&socket)?;
    let wake = os::wake()?;
    let notice = os::stop_notice()?;
    notice.drain();
    let _held = Held::new(holder)?;
    os::take_pending();
    let mut handlers = Vec::new();
    for signal in RELAYED {
        if let Some(handler) = Handler::install(signal, true)? {
            handlers.push((signal, handler));
        }
    }
    let saved = terminal_modes();
    let child = {
        let mut command = Command::new(program);
        command
            .arg(crate::CHILD_ARGUMENT)
            .env_clear()
            .envs(
                ENVIRONMENT
                    .iter()
                    .filter_map(|&name| Some((name, std::env::var_os(name)?))),
            )
            .env("INPUTRC", "/dev/null")
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::from(OwnedFd::from(theirs)));
        // The command, and with it this process's copy of the child's
        // socket, is dropped here, so the socket ends when the child does.
        // The child starts with the signals it sets blocked, and unblocks
        // them once they are set, so none takes its default action before
        // then.
        os::blocking(&crate::child::HANDLED, || command.spawn())??
    };
    let pid = libc::pid_t::try_from(child.id()).map_err(|_| io::Error::other("child id"))?;
    let mut supervisor = Supervisor {
        pid,
        socket,
        outgoing: request,
        written: 0,
        incoming: Vec::new(),
        reply: None,
        frame_open: None,
        stopping: false,
        boundary: false,
        signals: 0,
        handlers,
        holder,
        notice,
        watching: true,
        asked: false,
    };
    // A stop that came before the child's start is asked about at once.
    supervisor.consider_stop();
    let status = supervisor.run(wake);
    let Supervisor {
        reply,
        frame_open,
        signals,
        handlers,
        ..
    } = supervisor;
    let status = status?;
    if reply.is_none()
        && let Some(saved) = saved
    {
        // The child may have died without restoring the terminal.
        restore_terminal(&saved, paste);
    }
    drop(handlers);
    // Leaving, `_held` gives the holder back the program's own mask, which
    // lets a stop still pending through now, with the terminal restored.
    Ok(Ended {
        status,
        reply,
        frame_open,
        signals: signals | os::take_pending(),
    })
}

/// SIGTSTP held pending for the length of a prompt.
struct Held<'a>(&'a Holder);

impl<'a> Held<'a> {
    fn new(holder: &'a Holder) -> io::Result<Self> {
        holder.ask(Ask::Hold)?;
        Ok(Self(holder))
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let _ = self.0.ask(Ask::Release);
    }
}

struct Supervisor<'a> {
    pid: libc::pid_t,
    socket: UnixStream,
    /// The request, then each relay, in order; the first `written` bytes
    /// are sent.
    outgoing: Vec<u8>,
    written: usize,
    incoming: Vec<u8>,
    reply: Option<Message>,
    frame_open: Option<bool>,
    /// The child restored the terminal for Ctrl-Z.
    stopping: bool,
    /// The child read a paste's end and asks whether to stop.
    boundary: bool,
    signals: u64,
    handlers: Vec<(c_int, Handler)>,
    holder: &'a Holder,
    notice: &'static StopNotice,
    /// Wake up for stops sent to this process: not once one turned out
    /// to be this process's to keep (it blocks or ignores SIGTSTP).
    watching: bool,
    /// The child was told of a pending stop and has not stopped or asked
    /// at a paste's end since; meanwhile the notice is not watched (a
    /// signalfd stays readable while the stop is pending).
    asked: bool,
}

impl Supervisor<'_> {
    fn run(&mut self, wake: &Wake) -> io::Result<Option<ExitStatus>> {
        loop {
            let pending = os::take_pending();
            self.signals |= pending;
            for signal in RELAYED {
                if os::is_set(pending, signal) {
                    self.relay(Relay::Signal(signal));
                }
            }
            let mut fds = [
                os::pollfd(wake.fd()),
                os::pollfd(self.socket.as_raw_fd()),
                os::pollfd(self.notice.fd()),
            ];
            if self.written < self.outgoing.len() {
                fds[1].events |= libc::POLLOUT;
            }
            let watched = if self.watching && !self.asked { 3 } else { 2 };
            if !os::poll(&mut fds[..watched])? {
                continue;
            }
            if fds[0].revents != 0 {
                wake.drain();
            }
            if fds[2].revents != 0 {
                self.notice.drain();
                self.consider_stop();
            }
            if fds[1].revents & libc::POLLOUT != 0 {
                self.send();
            }
            if fds[1].revents & !libc::POLLOUT != 0 {
                let open = self.receive();
                if self.boundary {
                    self.boundary = false;
                    self.answer_boundary();
                }
                if self.stopping {
                    self.stopping = false;
                    self.stop_with_child();
                }
                if !open {
                    return self.reap();
                }
            }
        }
    }

    /// Whether a stop is pending for this process, as the holder sees it.
    fn pending_stop(&mut self) -> Stop {
        let stop = self.holder.ask(Ask::Pending).unwrap_or(Stop::None);
        if matches!(stop, Stop::Held | Stop::Ignored) {
            self.watching = false;
        }
        stop
    }

    /// A stop may have been sent: if one is pending and this process would
    /// take it, tell the child, which restores the terminal and says so
    /// unless a paste holds it; then its end asks again.
    fn consider_stop(&mut self) {
        if !self.asked && self.pending_stop() == Stop::Deliverable {
            self.asked = true;
            self.relay(Relay::Signal(libc::SIGTSTP));
        }
    }

    /// The child read a paste's end: tell it whether a stop is pending now.
    /// What came first, a stop or a continue, the kernel has settled.
    fn answer_boundary(&mut self) {
        let stop = self.pending_stop() == Stop::Deliverable;
        if !stop {
            self.asked = false;
        }
        self.relay(Relay::Boundary(stop));
    }

    /// The child's status, once its socket closed. It has exited or is
    /// exiting then (or broke the protocol, and is killed), so this blocks
    /// only briefly, whatever the signal mask.
    fn reap(&self) -> io::Result<Option<ExitStatus>> {
        loop {
            let mut status: c_int = 0;
            // SAFETY: `status` is a valid out-pointer; `pid` is this
            // process's unreaped child.
            let found = unsafe { libc::waitpid(self.pid, &mut status, 0) };
            if found == self.pid {
                return Ok(Some(ExitStatus::from_raw(status)));
            }
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EINTR) => {}
                // SIGCHLD is ignored, so the system reaped it.
                Some(libc::ECHILD) => return Ok(None),
                _ => return Err(error),
            }
        }
    }

    /// The child restored the terminal for Ctrl-Z: let the pending stop
    /// through (the shell sees the job stop, or this process's own handler
    /// runs), then, once continued, tell the child to take the terminal
    /// back. A stop withdrawn meanwhile by a continue does nothing.
    fn stop_with_child(&mut self) {
        let _ = self.holder.ask(Ask::Deliver);
        self.asked = false;
        self.relay(Relay::Continue);
    }

    /// Queue `relay` for the child after what is queued already, and send
    /// what the socket takes.
    fn relay(&mut self, relay: Relay) {
        if let Some(byte) = relay.byte() {
            self.outgoing.push(byte);
            self.send();
        }
    }

    /// Send what the socket takes of what is queued.
    fn send(&mut self) {
        while self.written < self.outgoing.len() {
            match send(&self.socket, &self.outgoing[self.written..]) {
                Ok(n) => self.written += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                // Full for now, or the child is gone: its exit says which.
                Err(error) => {
                    if error.kind() != io::ErrorKind::WouldBlock {
                        self.written = self.outgoing.len();
                    }
                    return;
                }
            }
        }
    }

    /// Read what the child sent; `false` at the end of the socket.
    fn receive(&mut self) -> bool {
        let mut chunk = [0u8; 8192];
        loop {
            match (&self.socket).read(&mut chunk) {
                Ok(0) => {
                    self.parse();
                    return false;
                }
                Ok(n) => {
                    self.incoming.extend_from_slice(&chunk[..n]);
                    if self.incoming.len() > MAX_LINE + 64 {
                        // Not a prompt child's messages: stop it, and wait.
                        self.incoming.clear();
                        // SAFETY: as in `run`; the child is not reaped.
                        unsafe { libc::kill(self.pid, libc::SIGKILL) };
                        return false;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    self.parse();
                    return error.kind() == io::ErrorKind::WouldBlock;
                }
            }
        }
    }

    fn parse(&mut self) {
        let mut rest = self.incoming.as_slice();
        while self.reply.is_none() {
            let mut cursor = rest;
            match Message::read(&mut cursor) {
                Ok(Some(message)) => {
                    rest = cursor;
                    match message {
                        Message::FrameOpened => self.frame_open = Some(true),
                        Message::FrameClosed => self.frame_open = Some(false),
                        Message::Stopping => self.stopping = true,
                        Message::Boundary => self.boundary = true,
                        message => self.reply = Some(message),
                    }
                }
                // Incomplete: wait for the rest.
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                // Nothing more, or not a valid message: no answer.
                Ok(None) | Err(_) => {
                    rest = &[];
                    break;
                }
            }
        }
        let consumed = self.incoming.len() - rest.len();
        self.incoming.drain(..consumed);
    }
}

/// Writes to a child that has gone fail with `EPIPE` instead of raising
/// SIGPIPE in this process.
#[cfg(target_os = "linux")]
fn no_sigpipe(_socket: &UnixStream) -> io::Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn send(socket: &UnixStream, bytes: &[u8]) -> io::Result<usize> {
    // SAFETY: `bytes` is valid for its length.
    let sent = unsafe {
        libc::send(
            socket.as_raw_fd(),
            bytes.as_ptr().cast(),
            bytes.len(),
            libc::MSG_NOSIGNAL,
        )
    };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

#[cfg(not(target_os = "linux"))]
fn no_sigpipe(socket: &UnixStream) -> io::Result<()> {
    let on: c_int = 1;
    // SAFETY: SO_NOSIGPIPE takes an int option value.
    let status = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            (&raw const on).cast(),
            libc::socklen_t::try_from(size_of::<c_int>()).unwrap_or(4),
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn send(socket: &UnixStream, bytes: &[u8]) -> io::Result<usize> {
    io::Write::write(&mut &*socket, bytes)
}

fn terminal_modes() -> Option<libc::termios> {
    let mut modes = MaybeUninit::<libc::termios>::zeroed();
    // SAFETY: `modes` is a writable termios.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, modes.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: filled in above.
    Some(unsafe { modes.assume_init() })
}

/// After a child ended without an answer, possibly without restoring the
/// terminal, do what Readline would have: turn paste marking off if the
/// prompt asked for it, whatever the modes (the terminal emulator keeps
/// that setting, not the terminal driver), and put the saved modes back if
/// they differ. Turning paste marking off again is harmless when Readline
/// already did. Neither when the terminal is this process's controlling
/// terminal and another process group is in the foreground: the terminal
/// is that job's then.
fn restore_terminal(saved: &libc::termios, paste: bool) {
    let Some(now) = terminal_modes() else {
        return;
    };
    // SAFETY: no memory is passed.
    let foreground = unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) };
    // SAFETY: as above.
    if foreground >= 0 && foreground != unsafe { libc::getpgrp() } {
        return;
    }
    if paste {
        let off = b"\x1b[?2004l";
        // SAFETY: writes from a static buffer; a failed write changes
        // nothing.
        unsafe { libc::write(libc::STDOUT_FILENO, off.as_ptr().cast(), off.len()) };
    }
    if !same_modes(&now, saved) {
        // SAFETY: `saved` is a termios tcgetattr filled in.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSADRAIN, saved) };
    }
}

/// The modes a program sets are the same. PENDIN is the kernel's own note
/// to reprint queued input, not one of them.
fn same_modes(a: &libc::termios, b: &libc::termios) -> bool {
    let local = |t: &libc::termios| t.c_lflag & !libc::PENDIN;
    a.c_iflag == b.c_iflag
        && a.c_oflag == b.c_oflag
        && a.c_cflag == b.c_cflag
        && local(a) == local(b)
        && a.c_cc == b.c_cc
}

#[cfg(test)]
mod tests {
    use super::marked;

    #[test]
    fn prompt_escapes_are_marked_invisible() {
        assert_eq!(
            marked("\x1b[1mSelect\x1b[0m: "),
            "\x01\x1b[1m\x02Select\x01\x1b[0m\x02: "
        );
        assert_eq!(marked("plain: "), "plain: ");
        assert_eq!(marked("cut \x1b[1"), "cut \x01\x1b[1\x02");
    }
}
