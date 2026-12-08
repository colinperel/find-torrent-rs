//! The program's side: start a prompt child, relay signals to it, and
//! take its answer.

use crate::os::{self, Handler, Wake};
use crate::wire::{MAX_LINE, Message, Request};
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
/// which restores the terminal and ends by the signal.
const RELAYED: [c_int; 5] = [
    libc::SIGINT,
    libc::SIGTERM,
    libc::SIGHUP,
    libc::SIGQUIT,
    libc::SIGALRM,
];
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

/// Line editing for a standalone program; see the crate documentation.
pub struct Editor {
    program: PathBuf,
    session: Mutex<Session>,
}

#[derive(Default)]
struct Session {
    /// Accepted lines, oldest first.
    history: Vec<Vec<u8>>,
    /// A prompt ended inside a paste whose end was not read.
    frame_open: bool,
}

impl Editor {
    /// Line editing for the standalone program at `program`, whose `main`
    /// calls [`crate::run_child_if_requested`] first.
    ///
    /// The caller declares that this process is that program and owns its
    /// signal handling: while a prompt is open, [`Editor::read_line`]
    /// replaces the dispositions of SIGINT, SIGTERM, SIGHUP, SIGQUIT,
    /// SIGALRM, and SIGTSTP (unless ignored) and SIGCHLD, and restores the
    /// previous ones before returning. A library has no business doing
    /// that to its host, so only a program's `main` should create this.
    pub fn standalone(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            session: Mutex::new(Session::default()),
        }
    }

    /// Show `prompt` and edit one line on the terminal of standard input
    /// and output; `None` at end of input.
    ///
    /// `terminal` names the terminal type for cursor movement (`None` for
    /// a dumb terminal); `paste` asks the terminal to mark pastes.
    ///
    /// SIGINT, from the keyboard or sent to this process, ends the prompt
    /// with `io::ErrorKind::Interrupted`. SIGTERM, SIGHUP, SIGQUIT, or
    /// SIGALRM sent to this process ends the prompt, restores the terminal,
    /// and is raised again under the previous disposition, which by default
    /// ends the process; if it returns, so does this, with `Interrupted`.
    /// When the prompt stops (Ctrl-Z), the terminal is restored and this
    /// process stops with it.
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
            run(&self.program, &request)?
        };
        if let Some(open) = ended.frame_open {
            session.frame_open = open;
        }
        if let Some(signal) = RELAYED[1..]
            .iter()
            .copied()
            .find(|&s| os::is_set(ended.signals, s))
        {
            // The terminal is restored and the previous disposition back.
            // SAFETY: raising a signal has no memory-safety preconditions.
            unsafe { libc::raise(signal) };
            return Err(interrupted());
        }
        if os::is_set(ended.signals, libc::SIGINT) || ended.status.signal() == Some(libc::SIGINT) {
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
            Some(Message::FrameOpened | Message::FrameClosed) | None => Err(io::Error::other(
                format!("the prompt ended without an answer ({})", ended.status),
            )),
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
    status: ExitStatus,
    /// Its final message, if it sent one.
    reply: Option<Message>,
    /// Whether a paste was open when it last said.
    frame_open: Option<bool>,
    /// Signals this process received meanwhile.
    signals: u64,
}

/// Run one prompt child to its end. Messages are read while waiting, so a
/// large answer never blocks the child, and the child's exit is noticed
/// through SIGCHLD, so a child that dies early never blocks this process.
fn run(program: &PathBuf, request: &[u8]) -> io::Result<Ended> {
    let (socket, theirs) = UnixStream::pair()?;
    socket.set_nonblocking(true)?;
    no_sigpipe(&socket)?;
    let wake = Wake::new()?;
    os::take_pending();
    let mut handlers = Vec::new();
    for signal in RELAYED.into_iter().chain([libc::SIGTSTP]) {
        if let Some(handler) = Handler::install(signal, true)? {
            handlers.push((signal, handler));
        }
    }
    // Waiting needs SIGCHLD even where it was ignored.
    if let Some(handler) = Handler::install(libc::SIGCHLD, false)? {
        handlers.push((libc::SIGCHLD, handler));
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
        command.spawn()?
    };
    let pid = libc::pid_t::try_from(child.id()).map_err(|_| io::Error::other("child id"))?;
    let mut supervisor = Supervisor {
        pid,
        socket,
        request,
        written: 0,
        incoming: Vec::new(),
        reply: None,
        frame_open: None,
        signals: 0,
        handlers,
    };
    let status = supervisor.run(&wake);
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
        restore_terminal(&saved);
    }
    drop(handlers);
    drop(wake);
    Ok(Ended {
        status,
        reply,
        frame_open,
        signals: signals | os::take_pending(),
    })
}

struct Supervisor<'a> {
    pid: libc::pid_t,
    socket: UnixStream,
    request: &'a [u8],
    written: usize,
    incoming: Vec<u8>,
    reply: Option<Message>,
    frame_open: Option<bool>,
    signals: u64,
    handlers: Vec<(c_int, Handler)>,
}

impl Supervisor<'_> {
    fn run(&mut self, wake: &Wake) -> io::Result<ExitStatus> {
        let mut socket_open = true;
        loop {
            let pending = os::take_pending();
            self.signals |= pending;
            for signal in RELAYED {
                if os::is_set(pending, signal) {
                    // The child is not reaped yet, so `pid` is still it.
                    // SAFETY: sending a signal has no memory-safety
                    // preconditions.
                    unsafe { libc::kill(self.pid, signal) };
                }
            }
            if let Some(status) = self.check_child()? {
                // Whatever the child wrote is already in the socket.
                if socket_open {
                    self.receive();
                }
                return Ok(status);
            }
            let socket = if socket_open {
                self.socket.as_raw_fd()
            } else {
                -1
            };
            let mut fds = [os::pollfd(wake.fd()), os::pollfd(socket)];
            if socket_open && self.written < self.request.len() {
                fds[1].events |= libc::POLLOUT;
            }
            if !os::poll(&mut fds)? {
                continue;
            }
            if fds[0].revents != 0 {
                wake.drain();
            }
            if fds[1].revents & libc::POLLOUT != 0 {
                self.send();
            }
            if fds[1].revents & !libc::POLLOUT != 0 && !self.receive() {
                // The child closed its end: it is exiting, and SIGCHLD
                // will say when.
                socket_open = false;
            }
        }
    }

    /// The child's status once it has exited; stops this process with it
    /// when it stops.
    fn check_child(&mut self) -> io::Result<Option<ExitStatus>> {
        let mut status: c_int = 0;
        // SAFETY: `status` is a valid out-pointer; `pid` is this process's
        // unreaped child.
        let found =
            unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        if found < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(None)
            } else {
                Err(error)
            };
        }
        if found == 0 {
            return Ok(None);
        }
        if libc::WIFSTOPPED(status) {
            self.stop_with_child(libc::WSTOPSIG(status));
            return Ok(None);
        }
        Ok(Some(ExitStatus::from_raw(status)))
    }

    /// The child restored the terminal and stopped: stop this process the
    /// same way, so the shell sees the job stop, then continue the child
    /// when continued (the shell continues both; a continue sent to this
    /// process alone continues the child too).
    fn stop_with_child(&mut self, signal: c_int) {
        let signal = if [libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU].contains(&signal) {
            signal
        } else {
            libc::SIGSTOP
        };
        let stop = || {
            // SAFETY: raising a signal has no memory-safety preconditions;
            // it is delivered to this thread before `raise` returns.
            unsafe { libc::raise(signal) };
        };
        match self.handlers.iter().find(|(s, _)| *s == signal) {
            Some((_, handler)) => handler.suspended(stop),
            None => stop(),
        }
        // A Ctrl-Z this process saw while the child handled it is done.
        if let Ok(bit) = u32::try_from(libc::SIGTSTP) {
            self.signals &= !1u64.checked_shl(bit).unwrap_or(0);
        }
        // SAFETY: as above; the stopped child is not reaped.
        unsafe { libc::kill(self.pid, libc::SIGCONT) };
    }

    /// Send what the socket takes of the request.
    fn send(&mut self) {
        while self.written < self.request.len() {
            match send(&self.socket, &self.request[self.written..]) {
                Ok(n) => self.written += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                // Full for now, or the child is gone: its exit says which.
                Err(error) => {
                    if error.kind() != io::ErrorKind::WouldBlock {
                        self.written = self.request.len();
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
                        self.incoming.clear();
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

/// Put back the modes saved before the prompt, unless this process is no
/// longer in the foreground (setting them would stop it).
fn restore_terminal(saved: &libc::termios) {
    // SAFETY: no memory is passed.
    let foreground = unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) };
    // SAFETY: as above.
    if foreground != unsafe { libc::getpgrp() } {
        return;
    }
    // SAFETY: `saved` is a termios tcgetattr filled in.
    unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSADRAIN, saved) };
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
