//! The fullscreen binary's terminal ownership through a real PTY: external
//! stops and interrupts, pastes queued with an exit, Esc and Ctrl+G, and
//! resizes, and a release page opened from it. Every service is a loopback
//! fixture or unreachable; the page opener is a stand-in.
#![cfg(unix)]

#[path = "support/server.rs"]
mod server;

use nix::pty::{Winsize, openpty};
use nix::sys::signal::{SigSet, Signal as NixSignal};
use nix::sys::termios::{
    LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcgetattr, tcsetattr,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const ROWS: u16 = 30;
const COLS: u16 = 100;
const DEADLINE: Duration = Duration::from_secs(20);
const TICK: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};
const SHELL: &str = "TROVA_TERMINAL_SHELL";
/// Another build of the binary to run, such as the release build.
const BINARY: &str = "TROVA_TUI_BIN";
const REPORT: &str = "TROVA_TERMINAL_REPORT";
/// Which of the binary's streams is on a second terminal (see [`Split`]).
const SPLIT: &str = "TROVA_TERMINAL_SPLIT";
/// The second terminal's path.
const OTHER: &str = "TROVA_TERMINAL_OTHER";
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";
const CTRL_Q: &str = "\x11";
const HELP: &str = "keyboard shortcuts";
const PUSH: &str = "\x1b[>1u";
const POP: &str = "\x1b[<1u";
/// Normal pointer tracking in SGR form, and its reset.
const POINTER_ON: &str = "\x1b[?1000h\x1b[?1006h";
const POINTER_OFF: &str = "\x1b[?1006l\x1b[?1000l";
const LEAVE_ALT: &str = "\x1b[?1049l";
static SPAWN: Mutex<()> = Mutex::new(());

fn nonzero(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

/// How the binary gets the terminal. `borrowed`: standard streams only, in
/// a new session with no controlling terminal (no job control).
/// `borrowed-blocking-stop`: the same, started with SIGTSTP blocked.
///
/// `job`: as the foreground job of a job-control shell. The shell records
/// the job's pid, each stop and its exit, then waits for a command file
/// from the test: after a stop, `resume` continues the job in the
/// foreground and `bg` in the background; after the exit, `resume` lets
/// the shell exit (which hangs up the terminal). `job-blocking-stop`: the
/// same, with SIGTSTP blocked by the shell before it starts the job;
/// `job-tostop`: the same, on a terminal that stops background writers.
/// `job-blocking-exit` or `job-ignoring-exit`: started with SIGTERM and
/// SIGHUP both blocked or both ignored, respectively.
/// `background`: a job the shell starts in the background with SIGTTOU
/// ignored, so a write or attribute change would not stop it; `fg` gives
/// it the terminal while it runs. `background-tostop`: the same, with
/// SIGTTOU at its default, on a terminal that stops background writers.
///
/// With [`SPLIT`], the binary's standard input or output is instead a
/// second terminal, lent to it and never a controlling terminal.
#[test]
#[ignore = "the shell the other tests run the binary from"]
fn shell() {
    use rustix::process::{WaitOptions, getpgrp, waitpid};
    use rustix::termios::tcsetpgrp;

    let Ok(mode) = std::env::var(SHELL) else {
        return;
    };
    rustix::process::setsid().unwrap();
    let background = mode.starts_with("background");
    let binary = std::env::var_os(BINARY).unwrap_or_else(|| env!("CARGO_BIN_EXE_trova").into());
    let mut binary = if matches!(mode.as_str(), "background" | "job-ignoring-exit") {
        // Only a shell can ignore a signal for the program without `unsafe`.
        let mut sh = Command::new("/bin/sh");
        let script = if background {
            "trap '' TTOU; exec \"$0\" --tui"
        } else {
            "trap '' TERM HUP; exec \"$0\" --tui"
        };
        sh.args(["-c", script]).arg(binary);
        sh
    } else {
        let mut binary = Command::new(binary);
        binary.arg("--tui");
        binary
    };
    binary
        .env_remove(SHELL)
        .env_remove(REPORT)
        .env_remove(BINARY)
        .env_remove(SPLIT)
        .env_remove(OTHER);
    // The terminal is the program's standard output (this test's own goes
    // nowhere, so nothing but the program writes to the terminal).
    let terminal = std::io::stdin().as_fd().try_clone_to_owned().unwrap();
    let other = std::env::var_os(OTHER).map(|path| {
        File::options()
            .read(true)
            .write(true)
            .custom_flags(nix::libc::O_NOCTTY)
            .open(path)
            .unwrap()
    });
    match (std::env::var(SPLIT).as_deref(), other) {
        (Ok("input"), Some(other)) => {
            binary.stdin(other).stdout(terminal);
        }
        (Ok("display"), Some(other)) => {
            binary.stdout(other);
        }
        _ => {
            binary.stdout(terminal);
        }
    }
    if mode.ends_with("-blocking-stop") {
        SigSet::from(NixSignal::SIGTSTP).thread_block().unwrap();
    }
    if mode == "job-blocking-exit" {
        let mut blocked = SigSet::from(NixSignal::SIGTERM);
        blocked.add(NixSignal::SIGHUP);
        blocked.thread_block().unwrap();
    }
    if mode.starts_with("borrowed") {
        panic!("exec trova: {}", binary.exec());
    }
    let stdin = std::io::stdin();
    rustix::process::ioctl_tiocsctty(&stdin).unwrap();
    let report = PathBuf::from(std::env::var_os(REPORT).unwrap());
    let command = |name: &str| fs::remove_file(report.with_file_name(name)).is_ok();
    let note = |line: String| {
        let mut file = File::options()
            .append(true)
            .create(true)
            .open(&report)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    };
    let pause = || std::thread::sleep(Duration::from_millis(10));
    #[expect(clippy::zombie_processes, reason = "reaped below with waitpid")]
    let job = binary.process_group(0).spawn().unwrap();
    let job = Pid::from_child(&job);
    if !background {
        tcsetpgrp(&stdin, job).unwrap();
    }
    // Taking the terminal back from the background would stop a shell
    // that did not block SIGTTOU.
    SigSet::from(NixSignal::SIGTTOU).thread_block().unwrap();
    note(format!("PID {}", job.as_raw_nonzero()));
    loop {
        let options = WaitOptions::UNTRACED | WaitOptions::NOHANG;
        let Some((_, status)) = waitpid(Some(job), options).unwrap() else {
            if command("fg") {
                tcsetpgrp(&stdin, job).unwrap();
            }
            pause();
            continue;
        };
        tcsetpgrp(&stdin, getpgrp()).unwrap();
        if let Some(signal) = status.stopping_signal() {
            // The signal first: once STOPPED is seen, it is there too.
            note(format!("STOP SIGNAL {signal}"));
            note("STOPPED".to_owned());
            loop {
                if command("resume") {
                    tcsetpgrp(&stdin, job).unwrap();
                    break;
                }
                if command("bg") {
                    break;
                }
                pause();
            }
            kill_process_group(job, Signal::CONT).unwrap();
            continue;
        }
        if let Some(signal) = status.terminating_signal() {
            note(format!("EXIT SIGNAL {signal}"));
        }
        note(format!("EXIT {:?}", status.exit_status()));
        while !command("resume") {
            pause();
        }
        std::process::exit(status.exit_status().unwrap_or(1));
    }
}

/// The binary's streams on two terminals: [`Split::Input`] reads a second
/// terminal and draws on the shell's; [`Split::Display`] reads the shell's
/// and draws on a second. The second is lent, never a controlling terminal.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Split {
    Input,
    Display,
}

const SPLITS: [Split; 2] = [Split::Input, Split::Display];

/// A window size: rows, then columns.
type Grid = (u16, u16);
const GRID: Grid = (ROWS, COLS);

/// A PTY as the test made it, closed on exec.
struct Pty {
    master: File,
    slave: File,
    /// Its attributes, with a non-default erase byte (which must survive a
    /// session as well as the flags) and TOSTOP if asked.
    initial: Termios,
}

impl Pty {
    fn open(tostop: bool, (rows, cols): Grid) -> Self {
        let size = Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pair = openpty(Some(&size), None).unwrap();
        for fd in [&pair.master, &pair.slave] {
            fcntl_setfd(fd, FdFlags::CLOEXEC).unwrap();
        }
        let slave = File::from(pair.slave);
        let mut initial = tcgetattr(&slave).unwrap();
        let erase = &mut initial.control_chars[SpecialCharacterIndices::VERASE as usize];
        *erase = if *erase == 0x08 { 0x7f } else { 0x08 };
        if tostop {
            initial.local_flags |= LocalFlags::TOSTOP;
        }
        tcsetattr(&slave, SetArg::TCSANOW, &initial).unwrap();
        let initial = tcgetattr(&slave).unwrap();
        Self {
            master: pair.master.into(),
            slave,
            initial,
        }
    }
}

struct Session {
    child: Child,
    root: TempDir,
    /// The display: the binary's standard output.
    master: File,
    slave: File,
    initial: Termios,
    parser: vt100::Parser,
    output: Vec<u8>,
    /// The binary's standard input, when it is not the display.
    input: Option<Pty>,
}

impl Session {
    fn start(mode: &str) -> Self {
        Self::with(mode, &[])
    }

    /// [`Session::start`] with environment variables added or replaced.
    fn with(mode: &str, env: &[(&str, &OsStr)]) -> Self {
        Self::open(mode, None, env)
    }

    /// [`Session::start`] on two terminals.
    fn split(mode: &str, split: Split) -> Self {
        Self::open(mode, Some(split), &[])
    }

    fn open(mode: &str, split: Option<Split>, env: &[(&str, &OsStr)]) -> Self {
        let mut session = Self::launch(mode, split, env, GRID, GRID);
        if !mode.starts_with("background") {
            session.until("the first frame", |s| s.contains("ctrl+q quit"));
        }
        session
    }

    /// [`Session::open`] with the display and the input terminal (if a
    /// second one) of the sizes given, without waiting for a frame.
    fn launch(
        mode: &str,
        split: Option<Split>,
        env: &[(&str, &OsStr)],
        display_grid: Grid,
        input_grid: Grid,
    ) -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        fs::create_dir_all(config.join("trova")).unwrap();
        fs::write(
            config.join("trova/config.toml"),
            "airdates = false\nhistory = false\n",
        )
        .unwrap();
        let media = root.path().join("media");
        for dir in ["Movies", "TV Shows"] {
            fs::create_dir_all(media.join(dir)).unwrap();
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .current_dir(root.path())
            .env("HOME", root.path())
            .env("XDG_CONFIG_HOME", config)
            .env("XDG_STATE_HOME", root.path().join("state"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("TROVA_MOVIES_DIR", media.join("Movies"))
            .env("TROVA_TV_DIR", media.join("TV Shows"))
            // Nothing listens on the discard port: the indexer probe fails.
            .env("PROWLARR_URL", "http://127.0.0.1:9/")
            .env("PROWLARR_API_KEY", "fixture-key")
            .env("TERM", "xterm-256color")
            .env("NO_COLOR", "1")
            .env(SHELL, mode)
            .env(REPORT, root.path().join("report"))
            .envs(std::env::var_os(BINARY).map(|b| (BINARY, std::path::absolute(b).unwrap())))
            .envs(env.iter().copied())
            .args(["--exact", "shell", "--ignored", "--quiet"]);
        // Until the child is started: no other session's PTY descriptors,
        // open before they are marked close-on-exec, reach this child.
        let spawn = SPAWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // TOSTOP belongs to the shell's terminal, its standard input.
        let tostop = mode.ends_with("-tostop");
        let display = Pty::open(tostop && split != Some(Split::Display), display_grid);
        let input = split.map(|split| Pty::open(tostop && split == Split::Display, input_grid));
        let (shell, other) = match (split, &input) {
            (Some(Split::Input), Some(input)) => (&display, Some(input)),
            (Some(Split::Display), Some(input)) => (input, Some(&display)),
            _ => (&display, None),
        };
        if let (Some(split), Some(other)) = (split, other) {
            let path = rustix::pty::ptsname(&other.master, Vec::new()).unwrap();
            let split = if split == Split::Input {
                "input"
            } else {
                "display"
            };
            command
                .env(SPLIT, split)
                .env(OTHER, OsStr::from_bytes(path.as_bytes()));
        }
        let child = command
            .stdin(shell.slave.try_clone().unwrap())
            .stdout(std::process::Stdio::null())
            .stderr(File::create(root.path().join("stderr")).unwrap())
            .spawn()
            .unwrap();
        drop(spawn);
        let (rows, cols) = display_grid;
        Self {
            child,
            root,
            master: display.master,
            slave: display.slave,
            initial: display.initial,
            parser: vt100::Parser::new(nonzero(rows), nonzero(cols), 0),
            output: Vec::new(),
            input,
        }
    }

    /// Type `keys` on the binary's standard input.
    fn send(&mut self, keys: &str) {
        let mut input = self.input.as_ref().map_or(&self.master, |pty| &pty.master);
        input.write_all(keys.as_bytes()).unwrap();
    }

    /// The attributes of the binary's standard input, if not the display.
    fn assert_input_attributes(&self) {
        if let Some(input) = &self.input {
            assert_eq!(tcgetattr(&input.slave).unwrap(), input.initial);
        }
    }

    fn pump(&mut self, timeout: &Timespec) -> bool {
        let mut fds = [PollFd::new(&self.master, PollFlags::IN)];
        match poll(&mut fds, Some(timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => return false,
            Ok(_) => {}
            Err(err) => panic!("PTY poll: {err}"),
        }
        let mut buf = [0; 8192];
        let Ok(n) = self.master.read(&mut buf) else {
            return false;
        };
        assert!(self.output.len() + n < 4 << 20, "PTY output limit");
        self.parser.process(&buf[..n]);
        self.output.extend_from_slice(&buf[..n]);
        n != 0
    }

    /// Pump output for `duration`.
    fn settle(&mut self, duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.pump(&TICK);
        }
    }

    fn screen(&self) -> String {
        self.parser.screen().contents().to_lowercase()
    }

    /// Wait until the fullscreen interface shows `ready`.
    fn until(&mut self, state: &str, ready: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if self.parser.screen().alternate_screen() && ready(&self.screen()) {
                return;
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                while self.pump(&TICK) {}
                panic!("exited {status} waiting for {state}: {}", self.diagnostic());
            }
            assert!(
                Instant::now() < deadline,
                "waiting for {state}: {}",
                self.diagnostic()
            );
            self.pump(&TICK);
        }
    }

    fn report(&self) -> String {
        fs::read_to_string(self.root.path().join("report")).unwrap_or_default()
    }

    fn until_reported(&mut self, line: &str) {
        let deadline = Instant::now() + DEADLINE;
        while !self.report().lines().any(|l| l == line) {
            assert!(
                Instant::now() < deadline,
                "waiting for {line}: {}",
                self.diagnostic()
            );
            self.pump(&TICK);
        }
    }

    /// The job's process group, in the job-control modes.
    fn job(&mut self) -> Pid {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(pid) = self.report().lines().find_map(|l| l.strip_prefix("PID ")) {
                return Pid::from_raw(pid.parse().unwrap()).unwrap();
            }
            assert!(Instant::now() < deadline, "no job: {}", self.diagnostic());
            self.pump(&TICK);
        }
    }

    fn resume(&self) {
        self.command("resume");
    }

    /// Have the shell act (see [`shell`]).
    fn command(&self, name: &str) {
        File::create(self.root.path().join(name)).unwrap();
    }

    /// The terminal exactly as the shell has it, and nothing written to it
    /// since the output was last cleared.
    fn assert_untouched(&mut self) {
        while self.pump(&TICK) {}
        assert_eq!(tcgetattr(&self.slave).unwrap(), self.initial);
        self.assert_input_attributes();
        assert_eq!(
            String::from_utf8_lossy(&self.output),
            "",
            "{}",
            self.diagnostic()
        );
    }

    fn diagnostic(&self) -> String {
        format!(
            "screen:\n{}\nreport:\n{}\nstderr:\n{}",
            self.parser.screen().contents(),
            self.report(),
            fs::read_to_string(self.root.path().join("stderr")).unwrap_or_default()
        )
    }

    /// The terminal as the program found it: the same attributes, the
    /// alternate screen, bracketed paste, pointer reports and the keyboard
    /// entry left, the cursor shown.
    fn assert_restored(&mut self) {
        while self.pump(&TICK) {}
        assert_eq!(tcgetattr(&self.slave).unwrap(), self.initial);
        self.assert_input_attributes();
        let screen = self.parser.screen();
        assert!(
            !screen.alternate_screen() && !screen.bracketed_paste() && !screen.hide_cursor(),
            "{}",
            self.diagnostic()
        );
        let output = String::from_utf8_lossy(&self.output);
        for query in [
            "\x1b[6n", "\x1b[5n", "\x1b[c", "\x1b[0c", "\x1b[>c", "\x1b[?u",
        ] {
            assert!(!output.contains(query), "asked the terminal {query:?}");
        }
        let pop = output.rfind(POP).expect("no keyboard pop");
        assert!(pop < output.rfind(LEAVE_ALT).unwrap());
        assert_eq!(output.matches(PUSH).count(), output.matches(POP).count());
        assert_eq!(screen.mouse_protocol_mode(), vt100::MouseProtocolMode::None);
        assert_eq!(
            screen.mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Default
        );
        let off = output.rfind(POINTER_OFF).expect("no pointer reset");
        assert!(off < output.rfind(LEAVE_ALT).unwrap());
        assert_eq!(
            output.matches(POINTER_ON).count(),
            output.matches(POINTER_OFF).count()
        );
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "no exit: {}", self.diagnostic());
            self.pump(&TICK);
        }
    }

    /// Read what a separate input terminal echoed (input left for the
    /// next reader, once the restored attributes echo it): the shell's
    /// exit, as its session leader, waits for that output to drain.
    fn drain_input_echo(&self) {
        let Some(input) = &self.input else { return };
        let mut master = &input.master;
        loop {
            let mut fds = [PollFd::new(master, PollFlags::IN)];
            if poll(&mut fds, Some(&TICK)).unwrap() == 0 {
                return;
            }
            let mut buf = [0; 4096];
            if master.read(&mut buf).unwrap_or(0) == 0 {
                return;
            }
        }
    }

    /// What the next reader of the terminal gets, in the attributes the
    /// program restored.
    fn next_reader_input(&self) -> Vec<u8> {
        let mut slave = self.input.as_ref().map_or(&self.slave, |pty| &pty.slave);
        let mut fds = [PollFd::new(slave, PollFlags::IN)];
        let wait = Timespec {
            tv_sec: 0,
            tv_nsec: 200_000_000,
        };
        if poll(&mut fds, Some(&wait)).unwrap() == 0 {
            return Vec::new();
        }
        let mut buf = [0; 4096];
        let n = slave.read(&mut buf).unwrap();
        buf[..n].to_vec()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(pid) = self.report().lines().find_map(|l| l.strip_prefix("PID ")) {
            let pid = Pid::from_raw(pid.parse().unwrap()).unwrap();
            let _ = kill_process_group(pid, Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn open_help(session: &mut Session) {
    // Ctrl+G (Esc) leaves the query field; then ? opens help.
    session.send("\x07?");
    session.until("help", |s| s.contains(HELP));
}

#[test]
fn quitting_with_a_paste_queued_leaves_later_input_for_the_shell() {
    for payload in ["", "q", "paste payload\r\nmore", &"x".repeat(300)] {
        let mut session = Session::start("borrowed");
        session.send(&format!("{CTRL_Q}{PASTE_START}{payload}{PASTE_END}zz\n"));
        let status = session.wait();
        assert_eq!(status.code(), Some(0), "{}", session.diagnostic());
        let input = String::from_utf8_lossy(&session.next_reader_input()).into_owned();
        assert_eq!(input, "zz\n", "payload {payload:?}");
        session.assert_restored();
    }
}

#[test]
fn an_interrupt_restores_the_terminal_and_exits() {
    let mut session = Session::start("borrowed");
    open_help(&mut session);
    kill_process(Pid::from_child(&session.child), Signal::INT).unwrap();
    let status = session.wait();
    assert_eq!(
        status.code(),
        Some(0),
        "{status:?}: {}",
        session.diagnostic()
    );
    session.assert_restored();
}

#[test]
fn termination_restores_the_terminal_before_signal_exit() {
    for signal in [Signal::TERM, Signal::HUP] {
        let mut session = Session::start("borrowed");
        open_help(&mut session);
        kill_process(Pid::from_child(&session.child), signal).unwrap();
        assert_eq!(session.wait().signal(), Some(signal.as_raw()));
        session.assert_restored();
    }
}

#[test]
fn termination_respects_inherited_blocks_and_ignored_dispositions() {
    for mode in ["job-blocking-exit", "job-ignoring-exit"] {
        let mut session = Session::start(mode);
        let job = session.job();
        for signal in [Signal::TERM, Signal::HUP] {
            kill_process_group(job, signal).unwrap();
        }
        open_help(&mut session);
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success(), "{}", session.diagnostic());
    }
}

#[test]
fn termination_after_job_control_resume_restores_the_terminal() {
    let mut session = Session::start("job");
    let job = session.job();
    kill_process_group(job, Signal::TSTP).unwrap();
    session.until_reported("STOPPED");
    session.assert_restored();
    session.output.clear();
    session.resume();
    session.until("resumed job", |s| s.contains("ctrl+q quit"));
    kill_process_group(job, Signal::TERM).unwrap();
    session.until_reported(&format!("EXIT SIGNAL {}", Signal::TERM.as_raw()));
    session.assert_restored();
    session.resume();
    assert_eq!(session.wait().code(), Some(1));
}

#[test]
fn an_external_stop_hands_back_a_cooked_terminal_and_resuming_repaints() {
    let mut session = Session::start("job");
    open_help(&mut session);
    let job = session.job();
    kill_process_group(job, Signal::TSTP).unwrap();
    session.until_reported("STOPPED");
    session.assert_restored();
    session.output.clear();
    session.resume();
    session.until("the help again", |s| s.contains(HELP));
    assert!(String::from_utf8_lossy(&session.output).contains(PUSH));
    assert!(String::from_utf8_lossy(&session.output).contains(POINTER_ON));
    session.send(CTRL_Q);
    session.until_reported("EXIT Some(0)");
    session.assert_restored();
    session.resume();
    assert!(session.wait().success());
}

#[test]
fn a_stop_the_caller_blocks_is_left_pending() {
    let mut session = Session::start("job-blocking-stop");
    let job = session.job();
    kill_process_group(job, Signal::TSTP).unwrap();
    session.settle(Duration::from_millis(500));
    assert!(!session.report().contains("STOPPED"));
    open_help(&mut session);
    session.send(CTRL_Q);
    session.until_reported("EXIT Some(0)");
    session.assert_restored();
    session.resume();
    assert!(session.wait().success());
}

#[test]
fn escape_and_ctrl_g_back_out() {
    let mut session = Session::start("borrowed");
    open_help(&mut session);
    // A raw ESC may begin a key sequence: it waits for the next byte.
    session.send("\x1b");
    session.settle(Duration::from_millis(300));
    assert!(session.screen().contains(HELP));
    // Ctrl+G after it is one Back, at once.
    session.send("\x07");
    session.until("help closed", |s| !s.contains(HELP));
    session.send("?");
    session.until("help", |s| s.contains(HELP));
    // A terminal that took the pushed keyboard mode reports Esc distinctly.
    session.send("\x1b[27u");
    session.until("help closed", |s| !s.contains(HELP));
    session.send("?");
    session.until("help", |s| s.contains(HELP));
    session.send("\x07");
    session.until("help closed", |s| !s.contains(HELP));
    session.send(CTRL_Q);
    assert!(session.wait().success(), "{}", session.diagnostic());
    session.assert_restored();
}

#[test]
fn a_resize_redraws_at_the_new_size() {
    let mut session = Session::start("borrowed");
    let footer = |s: &Session| s.parser.screen().rows(0, COLS).last().unwrap_or_default();
    let before = footer(&session);
    assert!(!before.trim().is_empty(), "{}", session.diagnostic());
    let (rows, cols) = (24, 80);
    rustix::termios::tcsetwinsize(
        &session.slave,
        rustix::termios::Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .unwrap();
    session
        .parser
        .screen_mut()
        .set_size(nonzero(rows), nonzero(cols));
    let deadline = Instant::now() + DEADLINE;
    while session
        .parser
        .screen()
        .rows(0, cols)
        .last()
        .unwrap_or_default()
        .trim()
        != before.trim()
    {
        assert!(Instant::now() < deadline, "{}", session.diagnostic());
        session.pump(&TICK);
    }
    session.send(CTRL_Q);
    assert!(session.wait().success());
    session.assert_restored();
}

#[test]
fn a_program_started_in_the_background_waits_for_the_terminal() {
    // Brought to the foreground, it takes the terminal then.
    let mut session = Session::start("background");
    let job = session.job();
    session.settle(Duration::from_millis(700));
    session.assert_untouched();
    session.command("fg");
    // The footer for whichever focus the probe has left by then.
    session.until("the first frame", |s| s.contains("q quit"));
    session.send(CTRL_Q);
    session.until_reported("EXIT Some(0)");
    session.assert_restored();
    session.resume();
    assert!(session.wait().success());
    // Interrupted before that, it leaves without touching the terminal.
    let mut session = Session::start("background");
    let job2 = session.job();
    assert_ne!(job, job2);
    session.settle(Duration::from_millis(700));
    kill_process_group(job2, Signal::INT).unwrap();
    session.until_reported("EXIT Some(0)");
    session.assert_untouched();
    session.resume();
    assert!(session.wait().success());
}

#[test]
fn a_job_continued_in_the_background_exits_on_an_interrupt_without_writing() {
    let mut session = Session::start("job-tostop");
    open_help(&mut session);
    let job = session.job();
    kill_process_group(job, Signal::TSTP).unwrap();
    session.until_reported("STOPPED");
    session.assert_restored();
    session.output.clear();
    session.command("bg");
    session.settle(Duration::from_millis(300));
    kill_process_group(job, Signal::INT).unwrap();
    // A write from the background would stop it again (TOSTOP).
    session.until_reported("EXIT Some(0)");
    assert_eq!(session.report().matches("STOPPED").count(), 1);
    session.assert_untouched();
    session.resume();
    assert!(session.wait().success());
}

#[test]
fn two_lent_terminals_are_read_and_drawn_on() {
    for split in SPLITS {
        let mut session = Session::split("borrowed", split);
        open_help(&mut session);
        session.send(&format!("{CTRL_Q}{PASTE_START}x{PASTE_END}zz\n"));
        let status = session.wait();
        assert_eq!(
            status.code(),
            Some(0),
            "{split:?}: {}",
            session.diagnostic()
        );
        let input = String::from_utf8_lossy(&session.next_reader_input()).into_owned();
        assert_eq!(input, "zz\n", "{split:?}");
        session.assert_restored();
    }
}

#[test]
fn a_program_started_in_the_background_waits_for_both_its_terminals() {
    for split in SPLITS {
        // Nothing would stop a write or an attribute change; in the
        // foreground of the shell's terminal it takes both.
        let mut session = Session::split("background", split);
        session.job();
        session.settle(Duration::from_millis(700));
        session.assert_untouched();
        session.command("fg");
        session.until("the first frame", |s| s.contains("q quit"));
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success());
        // A write or an attribute change would stop it (TOSTOP); an
        // interrupt before the foreground leaves both alone.
        let mut session = Session::split("background-tostop", split);
        let job = session.job();
        session.settle(Duration::from_millis(700));
        session.assert_untouched();
        kill_process_group(job, Signal::INT).unwrap();
        session.until_reported("EXIT Some(0)");
        assert!(!session.report().contains("STOPPED"), "{split:?}");
        session.assert_untouched();
        session.resume();
        assert!(session.wait().success());
    }
}

#[test]
fn a_job_on_two_terminals_continued_in_the_background_waits_for_both() {
    for split in SPLITS {
        let mut session = Session::split("job-tostop", split);
        open_help(&mut session);
        let job = session.job();
        kill_process_group(job, Signal::TSTP).unwrap();
        session.until_reported("STOPPED");
        session.assert_restored();
        session.output.clear();
        session.command("bg");
        session.settle(Duration::from_millis(300));
        // A write from the background would stop it again (TOSTOP).
        session.assert_untouched();
        assert_eq!(session.report().matches("STOPPED").count(), 1, "{split:?}");
        session.command("fg");
        session.until("the help again", |s| s.contains(HELP));
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success());
    }
}

/// Give `terminal` a window of `grid`.
fn set_grid(terminal: &File, (rows, cols): Grid) {
    let size = rustix::termios::Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    rustix::termios::tcsetwinsize(terminal, size).unwrap();
}

impl Session {
    /// Resize the display, and the screen that models it.
    fn resize_display(&mut self, grid: Grid) {
        set_grid(&self.slave, grid);
        self.parser
            .screen_mut()
            .set_size(nonzero(grid.0), nonzero(grid.1));
    }

    /// The furthest row and column (from 1) that any cursor position in
    /// the output from byte `since` addresses.
    fn furthest_position(&self, since: usize) -> Grid {
        let positions = regex::bytes::Regex::new(r"\x1b\[(\d+);(\d+)H").unwrap();
        let number = |m: Option<regex::bytes::Match>| -> u16 {
            std::str::from_utf8(m.unwrap().as_bytes())
                .unwrap()
                .parse()
                .unwrap()
        };
        positions
            .captures_iter(&self.output[since..])
            .map(|c| (number(c.get(1)), number(c.get(2))))
            .fold((0, 0), |(r, c), (row, col)| (r.max(row), c.max(col)))
    }

    /// The footer is on the last row of the display, `grid`.
    fn footer_on_last_row(&self, (rows, cols): Grid) -> bool {
        let screen = self.parser.screen();
        let last = screen
            .rows(0, cols)
            .nth(usize::from(rows) - 1)
            .unwrap_or_default();
        if screen.contents().to_lowercase().contains(HELP) {
            last.trim() == "Ctrl+G/Esc back"
        } else {
            last.contains("q quit") || last.contains("Ctrl+Q quit")
        }
    }

    /// Wait for a frame drawn on the whole display, `grid`, and on nothing
    /// beyond it: the footer on its last row, and every cursor position in
    /// the output from byte `since` inside it, one on its last row.
    fn until_fitted(&mut self, state: &str, grid: Grid, since: usize) {
        self.until(state, |_| true);
        let deadline = Instant::now() + DEADLINE;
        // A shrink can leave the previous footer on the last row until repaint.
        while !self.footer_on_last_row(grid) || self.furthest_position(since).0 < grid.0 {
            assert!(
                Instant::now() < deadline,
                "{state}: no footer on the last row of {grid:?}: {}",
                self.diagnostic()
            );
            self.pump(&TICK);
        }
        let (row, col) = self.furthest_position(since);
        assert!(
            row == grid.0 && col <= grid.1,
            "{state}: drew up to row {row}, column {col} on {grid:?}: {}",
            self.diagnostic()
        );
    }
}

/// The interface takes its size from its display, standard output, at
/// entry, on a resize of the display and when it takes the terminal back
/// after a stop: never from the input terminal, which may be another of
/// another size, and which may be the job's controlling terminal.
#[test]
fn the_display_sizes_the_interface_whichever_terminal_is_the_input() {
    let input_grid = (23, 86);
    for split in SPLITS {
        let mut display_grid = (31, 49);
        let mut session = Session::launch("job", Some(split), &[], display_grid, input_grid);
        session.until_fitted(&format!("{split:?} entry"), display_grid, 0);
        // Only the display changes.
        display_grid = (36, 107);
        let since = session.output.len();
        session.resize_display(display_grid);
        session.until_fitted(&format!("{split:?} display resized"), display_grid, since);
        // Only the input changes: nothing is drawn beyond the display.
        let since = session.output.len();
        set_grid(&session.input.as_ref().unwrap().slave, (40, 120));
        session.settle(Duration::from_millis(500));
        let (row, col) = session.furthest_position(since);
        assert!(
            row <= display_grid.0 && col <= display_grid.1,
            "{split:?} input resized: drew up to row {row}, column {col}: {}",
            session.diagnostic()
        );
        assert!(
            session.footer_on_last_row(display_grid),
            "{split:?} input resized: {}",
            session.diagnostic()
        );
        // Resized while stopped: the display's new size on return.
        let job = session.job();
        kill_process_group(job, Signal::TSTP).unwrap();
        session.until_reported("STOPPED");
        session.assert_restored();
        session.output.clear();
        display_grid = (27, 64);
        session.resize_display(display_grid);
        session.resume();
        session.until_fitted(&format!("{split:?} resumed"), display_grid, 0);
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success(), "{split:?}");
    }
}

/// A SIGSTOP leaves the terminal taken. Continued in the background, with
/// the display resized meanwhile, the program neither reads nor writes
/// either terminal, not even input queued before the continue; in the
/// foreground again, it reads the keys queued for it and repaints whole,
/// at the display's size, then leaves as usual.
#[test]
fn a_hard_stop_continued_in_the_background_leaves_both_terminals_alone() {
    for mode in ["job", "job-tostop"] {
        for split in SPLITS {
            let display_grid = (31, 49);
            let mut session = Session::launch(mode, Some(split), &[], display_grid, (23, 86));
            session.until_fitted(&format!("{mode} {split:?} entry"), display_grid, 0);
            // Startup's own repaints are over before the stop.
            session.until("startup done", |s| {
                s.contains("cannot reach prowlarr") && s.contains("episodes)")
            });
            let job = session.job();
            // Rounds, as which wakes the program first on the continue
            // (the queued key or its timer) is up to the scheduler.
            for (round, display_grid) in [(36, 107), (27, 64), (33, 90)].into_iter().enumerate() {
                let case = format!("{mode} {split:?} round {round}");
                // Stopped between frames: one stopped part way through
                // finishes when continued, wherever it is.
                session.settle(Duration::from_millis(200));
                kill_process_group(job, Signal::STOP).unwrap();
                let deadline = Instant::now() + DEADLINE;
                while session.report().matches("STOPPED").count() <= round {
                    assert!(Instant::now() < deadline, "{case}: no stop");
                    session.pump(&TICK);
                }
                // Everything written before the stop has been read.
                while session.pump(&TICK) {}
                session.resize_display(display_grid);
                let since = session.output.len();
                // One key queued before the continue, one typed after it.
                session.send("\x07");
                session.command("bg");
                session.settle(Duration::from_millis(300));
                session.send("?");
                session.settle(Duration::from_millis(300));
                assert_eq!(
                    String::from_utf8_lossy(&session.output[since..]),
                    "",
                    "{case}: {}",
                    session.diagnostic()
                );
                let stops = session.report().matches("STOPPED").count();
                assert_eq!(stops, round + 1, "{case}");
                let input = &session.input.as_ref().unwrap().slave;
                let unread = rustix::io::ioctl_fionread(input).unwrap();
                assert_eq!(unread, 2, "{case}: keys read in the background");
                session.command("fg");
                session.until_fitted(&format!("{case} foreground"), display_grid, since);
                session.until("the help", |s| s.contains(HELP));
                session.send("\x07");
                session.until("help closed", |s| !s.contains(HELP));
            }
            session.send(CTRL_Q);
            session.until_reported("EXIT Some(0)");
            session.assert_restored();
            session.resume();
            assert!(session.wait().success(), "{mode} {split:?}");
        }
    }
}

/// Hold up the program's writes to the display: fill the display's
/// output queue, through a descriptor of the test's own, until a byte
/// more would block even once the kernel has moved what it can along.
fn fill_display(session: &Session) {
    let path = rustix::pty::ptsname(&session.master, Vec::new()).unwrap();
    let mut display = File::options()
        .write(true)
        .custom_flags(nix::libc::O_NOCTTY | nix::libc::O_NONBLOCK)
        .open(OsStr::from_bytes(path.as_bytes()))
        .unwrap();
    // NULs: nothing on the screen.
    let mut written = 0;
    loop {
        for block in [&[0u8; 4096][..], &[0]] {
            loop {
                match display.write(block) {
                    Ok(n) => written += n,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(err) => panic!("filling the display: {err}"),
                }
                assert!(written < 4 << 20, "the display never filled");
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        match display.write(&[0]) {
            Ok(n) => written += n,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return,
            Err(err) => panic!("filling the display: {err}"),
        }
    }
}

/// Wait until `n` bytes are waiting on the binary's standard input (the
/// count can lag what was typed).
fn until_unread(session: &Session, n: i32, state: &str) {
    let input = session
        .input
        .as_ref()
        .map_or(&session.slave, |pty| &pty.slave);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let unread = rustix::io::ioctl_fionread(input).unwrap();
        if unread == n as u64 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{state}: {unread} bytes unread, not {n}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Stop the job with SIGSTOP and wait for the shell to see it.
fn hard_stop(session: &Session, job: Pid, state: &str) {
    kill_process_group(job, Signal::STOP).unwrap();
    let deadline = Instant::now() + DEADLINE;
    while !session.report().contains("STOPPED") {
        assert!(Instant::now() < deadline, "{state}: no stop");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The paste payload of
/// [`a_paste_being_read_at_a_hard_stop_is_read_no_further_in_the_background`].
const PAYLOAD: usize = 840;

/// How many fresh setups
/// [`a_paste_being_read_at_a_hard_stop_is_read_no_further_in_the_background`]
/// may make per stream orientation, each after one missed its window.
const SETUPS: usize = 5;

/// Launch the program on `split`, open a paste in the query, and stop the
/// job twice: with the paste open while [`PAYLOAD`] bytes of it are
/// queued, then, back in the foreground, once it has begun reading them.
/// The session, its job stopped, and the bytes of the payload still
/// unread, strictly between none and all of it.
///
/// `Err`: the second stop took effect only after the program had read the
/// whole payload, with the signals and reports exactly as expected
/// otherwise (two stops, each by SIGSTOP, no exit). That window is a
/// matter of scheduling, so the setup is abandoned for a fresh one.
/// Anything else panics.
fn stopped_while_reading_a_paste(split: Split, state: &str) -> Result<(Session, u64), String> {
    let display_grid = (31, 49);
    let mut session = Session::launch("job", Some(split), &[], display_grid, (23, 86));
    session.until_fitted(&format!("{state} entry"), display_grid, 0);
    session.until("startup done", |s| {
        s.contains("cannot reach prowlarr") && s.contains("episodes)")
    });
    session.settle(Duration::from_millis(200));
    let job = session.job();
    // Into the query, so what is read shows, in order.
    session.send("/");
    session.until("the query", |s| s.contains("esc leave box"));
    session.send(&format!("{PASTE_START}start"));
    session.settle(Duration::from_millis(150));
    until_unread(&session, 0, &format!("{state}: paste opened"));
    // Stopped with the paste open; its payload queued meanwhile; back
    // in the foreground until the first of it is read, then stopped
    // again in the middle of reading it.
    hard_stop(&session, job, state);
    session.send(&"v".repeat(PAYLOAD));
    until_unread(&session, PAYLOAD as i32, &format!("{state}: payload"));
    let input = &session.input.as_ref().unwrap().slave;
    session.resume();
    let deadline = Instant::now() + DEADLINE;
    while rustix::io::ioctl_fionread(input).unwrap() >= PAYLOAD as u64 {
        assert!(Instant::now() < deadline, "{state}: the paste is not read");
    }
    kill_process_group(job, Signal::STOP).unwrap();
    let deadline = Instant::now() + DEADLINE;
    while session.report().matches("STOPPED").count() < 2 {
        assert!(Instant::now() < deadline, "{state}: no second stop");
        std::thread::sleep(Duration::from_millis(10));
    }
    let left = rustix::io::ioctl_fionread(input).unwrap();
    let report = session.report();
    let stop = format!("STOP SIGNAL {}", Signal::STOP.as_raw());
    let stops: Vec<&str> = report.lines().filter(|l| l.starts_with("STOP")).collect();
    if left == 0 && stops == [&*stop, "STOPPED", &*stop, "STOPPED"] && !report.contains("EXIT") {
        return Err(format!(
            "{state}: whole payload read before the second stop; report:\n{report}"
        ));
    }
    assert!(
        0 < left && left < PAYLOAD as u64,
        "{state}: not stopped while reading the paste ({left} left)"
    );
    Ok((session, left))
}

/// A SIGSTOP while a paste is being read, a continue in the background
/// with the rest of the paste, its end and a key typed while stopped: the
/// program starts no read of it until the foreground, then reads the paste
/// through its end (a Ctrl+Q inside it is text) and the keys after it.
/// Only a lent input read with the display as the controlling terminal
/// can take one read there: the capped read whose check came before the
/// stop. Nothing typed after it is read, and a stop with nothing queued
/// lets no read through.
#[test]
fn a_paste_being_read_at_a_hard_stop_is_read_no_further_in_the_background() {
    for split in SPLITS {
        let state = format!("{split:?}");
        let mut missed = Vec::new();
        let (mut session, left) = loop {
            match stopped_while_reading_a_paste(split, &state) {
                Ok(setup) => break setup,
                Err(miss) => missed.push(miss),
            }
            assert!(
                missed.len() < SETUPS,
                "{state}: no setup of {SETUPS} stopped the paste being read:\n{}",
                missed.join("\n")
            );
        };
        if !missed.is_empty() {
            eprintln!(
                "{state}: {} setup(s) missed the window:\n{}",
                missed.len(),
                missed.join("\n")
            );
        }
        // Typed while stopped, the shell in the foreground.
        let rest = format!("END-while-stopped{CTRL_Q}{PASTE_END}?");
        session.send(&rest);
        let queued = left as i32 + rest.len() as i32;
        until_unread(&session, queued, &format!("{state}: typed while stopped"));
        while session.pump(&TICK) {}
        let display_grid = (36, 107);
        session.resize_display(display_grid);
        let since = session.output.len();
        session.command("bg");
        session.settle(Duration::from_millis(500));
        let stops = session.report().matches("STOPPED").count();
        assert_eq!(stops, 2, "{state}: {}", session.diagnostic());
        // At most the read admitted before the stop, capped inside the
        // paste at the length of its end: a lent input on a controlling
        // display only.
        let unread = rustix::io::ioctl_fionread(&session.input.as_ref().unwrap().slave).unwrap();
        let admitted = match split {
            Split::Input => PASTE_END.len(),
            Split::Display => 0,
        };
        assert!(
            [queued, queued - admitted as i32].contains(&(unread as i32)),
            "{state}: read in the background: {unread} bytes unread, not {queued}{}",
            match split {
                Split::Input => format!(" or {}", queued - admitted as i32),
                Split::Display => String::new(),
            }
        );
        // No read after it: a key typed now stays unread.
        session.send("x");
        until_unread(&session, unread as i32 + 1, &format!("{state}: typed"));
        session.settle(Duration::from_millis(500));
        until_unread(
            &session,
            unread as i32 + 1,
            &format!("{state}: read again in the background"),
        );
        let held = String::from_utf8_lossy(&session.output[since..]).into_owned();
        assert_eq!(held, "", "{state}: written in the background");
        session.command("fg");
        session.until("the paste and the keys after it", |s| {
            s.contains("vend-while-stopped ?x")
        });
        until_unread(&session, 0, &format!("{state}: in the foreground"));
        session.until_fitted(&format!("{state} foreground"), display_grid, since);
        // Stopped with nothing queued, no read is under way: a key typed
        // while stopped is not read in the background at all.
        kill_process_group(session.job(), Signal::STOP).unwrap();
        let deadline = Instant::now() + DEADLINE;
        while session.report().matches("STOPPED").count() < 3 {
            assert!(Instant::now() < deadline, "{state}: no third stop");
            std::thread::sleep(Duration::from_millis(10));
        }
        session.send("y");
        until_unread(&session, 1, &format!("{state}: typed while stopped again"));
        session.command("bg");
        session.settle(Duration::from_millis(500));
        until_unread(
            &session,
            1,
            &format!("{state}: read in the background after an idle stop"),
        );
        session.command("fg");
        session.until("the key typed while stopped again", |s| {
            s.contains("vend-while-stopped ?xy")
        });
        until_unread(&session, 0, &format!("{state}: in the foreground again"));
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success(), "{state}");
    }
}

/// A SIGSTOP just after a frame is complete, then a display resize and a
/// continue in the background: the program finds the new grid only after
/// the terminals stopped being ours, and writes nothing for it until the
/// foreground.
#[test]
fn a_resize_during_a_hard_stop_after_a_frame_waits_for_the_foreground() {
    const HIDE: &[u8] = b"\x1b[?25l";
    for (mode, split) in ["job", "job-tostop"]
        .into_iter()
        .flat_map(|mode| SPLITS.map(|split| (mode, split)))
    {
        let state = format!("{mode} {split:?}");
        let display_grid = (31, 49);
        let mut session = Session::launch(mode, Some(split), &[], display_grid, (23, 86));
        session.until_fitted(&format!("{state} entry"), display_grid, 0);
        session.until("startup done", |s| {
            s.contains("cannot reach prowlarr") && s.contains("episodes)")
        });
        session.settle(Duration::from_millis(200));
        let job = session.job();
        // Stopped as soon as the help's frame is complete: its last write,
        // hiding the cursor, has reached the display.
        // Read straight off the display, the screen parsed only after the
        // stop: the stop comes right after the frame, not a parse later.
        session.send("?");
        let mut frame = Vec::new();
        let deadline = Instant::now() + DEADLINE;
        loop {
            let mut fds = [PollFd::new(&session.master, PollFlags::IN)];
            if poll(&mut fds, Some(&TICK)).unwrap() > 0 {
                let mut buf = [0; 65536];
                let n = session.master.read(&mut buf).unwrap();
                frame.extend_from_slice(&buf[..n]);
                // Match the suffix of "Keyboard shortcuts": ratatui's cell diff
                // can skip an earlier letter if the splash wordmark behind the
                // dialog already has the same styled glyph in that cell.
                let help = frame.windows(9).any(|w| w == b"shortcuts");
                if help && frame.ends_with(HIDE) {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "{state}: no help frame");
        }
        kill_process_group(job, Signal::STOP).unwrap();
        session.parser.process(&frame);
        session.output.extend_from_slice(&frame);
        hard_stop(&session, job, &state);
        while session.pump(&TICK) {}
        let display_grid = (36, 107);
        session.resize_display(display_grid);
        let since = session.output.len();
        session.command("bg");
        session.settle(Duration::from_millis(550));
        let stops = session.report().matches("STOPPED").count();
        assert_eq!(stops, 1, "{state}: {}", session.diagnostic());
        let held = String::from_utf8_lossy(&session.output[since..]).into_owned();
        assert_eq!(held, "", "{state}: written in the background");
        session.command("fg");
        session.until_fitted(&format!("{state} foreground"), display_grid, since);
        session.until("the help", |s| s.contains(HELP));
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success(), "{state}");
    }
}

/// A write held up by a full display when a SIGSTOP comes can finish once
/// continued in the background; nothing new starts after it. Here the
/// clear for a display resize is held up: neither the cursor shown again
/// as the old frame is dropped nor a read of input already waiting
/// follows it until the foreground.
#[test]
fn a_resize_held_up_across_a_hard_stop_starts_nothing_after_it() {
    const SHOW: &[u8] = b"\x1b[?25h";
    for split in SPLITS {
        let display_grid = (31, 49);
        let mut session = Session::launch("job", Some(split), &[], display_grid, (23, 86));
        session.until_fitted(&format!("{split:?} entry"), display_grid, 0);
        session.until("startup done", |s| {
            s.contains("cannot reach prowlarr") && s.contains("episodes)")
        });
        session.settle(Duration::from_millis(200));
        let job = session.job();
        // The display full, then resized: the clear for the resize is
        // held up before the key is typed.
        fill_display(&session);
        let display_grid = (36, 107);
        session.resize_display(display_grid);
        std::thread::sleep(Duration::from_millis(300));
        session.send("?");
        until_unread(&session, 1, &format!("{split:?}: typed"));
        std::thread::sleep(Duration::from_millis(200));
        hard_stop(&session, job, &format!("{split:?}"));
        until_unread(&session, 1, &format!("{split:?}: read before the stop"));
        // Drained while stopped; the clear finishes once continued.
        let stopped = session.output.len();
        while session.pump(&TICK) {}
        session.command("bg");
        session.settle(Duration::from_millis(500));
        let stops = session.report().matches("STOPPED").count();
        assert_eq!(stops, 1, "{split:?}: {}", session.diagnostic());
        until_unread(&session, 1, &format!("{split:?}: read in the background"));
        let held = &session.output[stopped..];
        let shown = held.windows(SHOW.len()).filter(|w| *w == SHOW).count();
        let held = String::from_utf8_lossy(held).replace('\0', "");
        assert_eq!(shown, 0, "{split:?}: written in the background: {held:?}");
        let since = session.output.len();
        session.command("fg");
        session.until_fitted(&format!("{split:?} foreground"), display_grid, since);
        session.until("the help", |s| s.contains(HELP));
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success(), "{split:?}");
    }
}

/// Keys read together are acted on one at a time, each only while both
/// terminals are ours: of copies typed together, one held up by a full
/// display when a SIGSTOP comes can finish once continued in the
/// background; the rest wait for the foreground, as does a read.
#[test]
fn copies_typed_together_wait_out_a_hard_stop_after_the_first() {
    use axum::{Json, Router, routing::get};
    use serde_json::json;
    const COPY: &[u8] = b"\x1b]52;c;";
    let copies = |output: &[u8]| output.windows(COPY.len()).filter(|w| *w == COPY).count();

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let prowlarr = runtime.block_on(server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id": 1, "name": "Fixture", "enable": true}])) }),
            )
            .route(
                "/api/v1/search",
                get(|| async {
                    Json(json!([{
                        "title": "Fixture Film 2025", "guid": "fixture", "indexerId": 1,
                        "protocol": "torrent", "seeders": 30,
                        "downloadUrl": "https://fixture.invalid/file.torrent"
                    }]))
                }),
            ),
    ));
    for split in SPLITS {
        let env = [("PROWLARR_URL", prowlarr.url.as_ref())];
        let display_grid = (36, 107);
        let mut session = Session::launch("job", Some(split), &env, display_grid, (23, 86));
        session.until_fitted(&format!("{split:?} entry"), display_grid, 0);
        session.send("fixture\r");
        session.until("the result", |s| {
            s.contains("1 of 1") && !s.contains("esc cancels")
        });
        session.send("\r");
        session.settle(Duration::from_millis(300));
        let start = session.output.len();
        session.send("c");
        let deadline = Instant::now() + DEADLINE;
        while copies(&session.output[start..]) == 0 {
            assert!(
                Instant::now() < deadline,
                "{split:?}: no copy: {}",
                session.diagnostic()
            );
            session.pump(&TICK);
        }
        session.settle(Duration::from_millis(200));
        let job = session.job();
        // The display full, then four copies read at once: the first is
        // held up, the others still to be acted on.
        fill_display(&session);
        let start = session.output.len();
        session.send("cccc");
        until_unread(&session, 0, &format!("{split:?}: copies typed"));
        std::thread::sleep(Duration::from_millis(200));
        hard_stop(&session, job, &format!("{split:?}"));
        session.send("?");
        until_unread(&session, 1, &format!("{split:?}: typed while stopped"));
        while session.pump(&TICK) {}
        session.command("bg");
        session.settle(Duration::from_millis(500));
        let stops = session.report().matches("STOPPED").count();
        assert_eq!(stops, 1, "{split:?}: {}", session.diagnostic());
        until_unread(&session, 1, &format!("{split:?}: read in the background"));
        let early = copies(&session.output[start..]);
        assert!(
            early <= 1,
            "{split:?}: {early} copies before the foreground"
        );
        session.command("fg");
        session.until("the help", |s| s.contains(HELP));
        let deadline = Instant::now() + DEADLINE;
        while copies(&session.output[start..]) < 4 {
            assert!(
                Instant::now() < deadline,
                "{split:?}: copies lost: {}",
                session.diagnostic()
            );
            session.pump(&TICK);
        }
        session.send(CTRL_Q);
        session.until_reported("EXIT Some(0)");
        session.assert_restored();
        session.resume();
        assert!(session.wait().success(), "{split:?}");
        assert_eq!(copies(&session.output[start..]), 4, "{split:?}");
    }
}

#[test]
fn losing_the_display_still_restores_the_input_terminal() {
    let mut session = Session::split("job", Split::Display);
    // Hang up the display only; the input stays a foreground terminal.
    session.master = File::open("/dev/null").unwrap();
    // Help changes the screen, so drawing it writes to the lost display.
    session.send("\x07?");
    session.until_reported("EXIT Some(1)");
    session.assert_input_attributes();
    session.resume();
    assert_eq!(session.wait().code(), Some(1));
}

#[test]
fn a_display_lost_while_stopped_ends_the_program_when_resumed() {
    let mut session = Session::split("job", Split::Display);
    open_help(&mut session);
    let job = session.job();
    kill_process_group(job, Signal::TSTP).unwrap();
    session.until_reported("STOPPED");
    session.assert_restored();
    // Hang up the display only; the input stays the job's terminal.
    session.master = File::open("/dev/null").unwrap();
    session.resume();
    // No key: taking the terminal back fails, rather than waiting for a
    // display that will never be in the foreground.
    session.until_reported("EXIT Some(1)");
    session.assert_input_attributes();
    assert!(session.report().matches("STOPPED").count() == 1);
    session.resume();
    assert_eq!(session.wait().code(), Some(1));
}

#[test]
fn a_display_lost_while_stopped_ends_the_program_continued_in_the_background() {
    let mut session = Session::split("job", Split::Display);
    open_help(&mut session);
    let job = session.job();
    kill_process_group(job, Signal::TSTP).unwrap();
    session.until_reported("STOPPED");
    session.assert_restored();
    session.master = File::open("/dev/null").unwrap();
    // Continued with the input (its controlling terminal) still another
    // group's: that wait must not hide the lost display.
    session.command("bg");
    if cfg!(target_os = "macos") {
        // A hung-up lent terminal answers as any lent one does there
        // (ENOTTY), so the loss shows only once the input is its own and
        // the display is written: it waits, then fails in the foreground.
        session.settle(Duration::from_millis(500));
        assert!(
            !session.report().contains("EXIT"),
            "{}",
            session.diagnostic()
        );
        session.command("fg");
    }
    session.until_reported("EXIT Some(1)");
    session.assert_input_attributes();
    assert_eq!(session.report().matches("STOPPED").count(), 1);
    let stderr = fs::read_to_string(session.root.path().join("stderr")).unwrap();
    assert!(stderr.contains("error"), "{stderr}");
    session.resume();
    assert_eq!(session.wait().code(), Some(1));
}

/// Open a paste into the query field and let the program read into it.
fn open_paste(session: &mut Session) {
    // The failed startup probe moves focus off the query field: after it,
    // / focuses the field again.
    session.until("the probe", |s| s.contains("cannot reach prowlarr"));
    session.send("/");
    session.until("the query field", |s| s.contains("esc leave box"));
    session.send(&format!("{PASTE_START}benign"));
    session.settle(Duration::from_millis(200));
}

#[test]
fn an_interrupt_during_a_paste_leaves_what_follows_its_end_for_the_shell() {
    for _ in 0..3 {
        let mut session = Session::start("borrowed");
        open_paste(&mut session);
        // The end arrives with the interrupt already pending.
        kill_process(Pid::from_child(&session.child), Signal::INT).unwrap();
        session.send(&format!("{PASTE_END}zz\n"));
        assert_eq!(session.wait().code(), Some(0), "{}", session.diagnostic());
        let input = String::from_utf8_lossy(&session.next_reader_input()).into_owned();
        assert_eq!(input, "zz\n");
        session.assert_restored();
    }
}

#[test]
fn termination_waits_for_a_partial_paste_marker_only_while_the_display_lives() {
    for lose_display in [false, true] {
        let mut session = Session::split("job", Split::Display);
        let job = session.job();
        session.send("\x1b[20");
        session.settle(Duration::from_millis(200));
        until_unread(&session, 0, "paste prefix held");
        kill_process_group(job, Signal::TERM).unwrap();
        session.settle(Duration::from_millis(200));
        assert!(!session.report().contains("EXIT"));
        if lose_display {
            session.master = File::open("/dev/null").unwrap();
        } else {
            session.send(&format!("0~benign{PASTE_END}zz\n"));
        }
        session.until_reported(&format!("EXIT SIGNAL {}", Signal::TERM.as_raw()));
        session.assert_input_attributes();
        if !lose_display {
            session.assert_restored();
            assert_eq!(session.next_reader_input(), b"zz\n");
            session.drain_input_echo();
        }
        session.resume();
        assert_eq!(session.wait().code(), Some(1));
    }
}

#[test]
fn a_stop_during_a_paste_hands_back_at_its_end() {
    let mut session = Session::start("job");
    let job = session.job();
    open_paste(&mut session);
    kill_process_group(job, Signal::TSTP).unwrap();
    session.settle(Duration::from_millis(300));
    assert!(
        !session.report().contains("STOPPED"),
        "stopped inside a paste"
    );
    session.send(&format!("{PASTE_END}zz\n"));
    session.until_reported("STOPPED");
    let input = String::from_utf8_lossy(&session.next_reader_input()).into_owned();
    assert_eq!(input, "zz\n");
    session.assert_restored();
    // The paste itself was the program's.
    session.resume();
    session.until("the paste", |s| s.contains("benign"));
    session.send(CTRL_Q);
    session.until_reported("EXIT Some(0)");
    session.assert_restored();
    session.resume();
    assert!(session.wait().success());
}

/// An exit waiting for the end of an open paste (an interrupt's here),
/// then a SIGSTOP, input typed with the shell in the foreground and a
/// continue in the background: the program reads none of it, and is not
/// stopped by a read, until the foreground; then it reads the paste
/// through its end and leaves what follows for the shell.
#[test]
fn an_exit_waiting_for_a_paste_end_reads_nothing_in_the_background() {
    for split in [None, Some(Split::Input), Some(Split::Display)] {
        let state = format!("{split:?}");
        let mut session = Session::open("job", split, &[]);
        exit_waiting_in_the_background(&mut session, &state);
        session.command("fg");
        session.send(&format!("{PASTE_END}zz\n"));
        session.until_reported("EXIT Some(0)");
        let input = String::from_utf8_lossy(&session.next_reader_input()).into_owned();
        assert_eq!(input, "zz\n", "{state}");
        session.assert_restored();
        session.drain_input_echo();
        session.resume();
        assert!(session.wait().success(), "{state}");
    }
}

/// As above, but a lent terminal hangs up while the exit waits in the
/// background: the paste can no longer end, so the program ends without
/// waiting for the foreground, typed input still queued and unread.
#[test]
fn a_terminal_lost_while_an_exit_waits_in_the_background_ends_it() {
    for split in SPLITS {
        let state = format!("{split:?}");
        let mut session = Session::split("job", split);
        exit_waiting_in_the_background(&mut session, &state);
        let lost = File::open("/dev/null").unwrap();
        match split {
            Split::Input => session.input.as_mut().unwrap().master = lost,
            Split::Display => session.master = lost,
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.report().contains("EXIT") {
            assert!(
                Instant::now() < deadline,
                "{state}: {}",
                session.diagnostic()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let report = session.report();
        assert!(
            report.lines().any(|l| l == "EXIT Some(0)"),
            "{state}: {report}"
        );
        assert_eq!(report.matches("STOPPED").count(), 1, "{state}: {report}");
        session.resume();
        assert!(session.wait().success(), "{state}");
    }
}

/// An exit waiting in the foreground for the end of an open paste, on a
/// display that hangs up: the paste can no longer be shown to end, so the
/// program ends without another byte and restores its input terminal.
/// Both when the wait started there and when it came back there after a
/// stop and a continue in the background.
#[test]
fn a_display_lost_while_an_exit_waits_in_the_foreground_restores_input() {
    for returned in [false, true] {
        let state = format!("returned {returned}");
        let mut session = Session::split("job", Split::Display);
        if returned {
            exit_waiting_in_the_background(&mut session, &state);
            session.command("fg");
        } else {
            let job = session.job();
            open_paste(&mut session);
            until_unread(&session, 0, &format!("{state}: paste opened"));
            kill_process_group(job, Signal::INT).unwrap();
        }
        session.settle(Duration::from_millis(500));
        assert!(!session.report().contains("EXIT"), "{state}: no wait");
        session.master = File::open("/dev/null").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.report().contains("EXIT") {
            assert!(
                Instant::now() < deadline,
                "{state}: {}",
                session.diagnostic()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let report = session.report();
        assert!(
            report.lines().any(|l| l == "EXIT Some(0)"),
            "{state}: {report}"
        );
        session.assert_input_attributes();
        let stops = usize::from(returned);
        assert_eq!(
            report.matches("STOPPED").count(),
            stops,
            "{state}: {report}"
        );
        session.resume();
        assert!(session.wait().success(), "{state}");
    }
}

/// As above, but the rest of the paste and a line after it arrive while
/// the job is stopped, and the display hangs up before it continues in
/// the foreground: what already arrived is still read through the paste's
/// end, and the line after it is left for the shell.
#[test]
fn a_display_lost_with_a_paste_end_queued_still_reads_through_it() {
    let mut session = Session::split("job", Split::Display);
    let job = session.job();
    open_paste(&mut session);
    until_unread(&session, 0, "paste opened");
    kill_process_group(job, Signal::INT).unwrap();
    session.settle(Duration::from_millis(400));
    assert!(!session.report().contains("EXIT"), "no wait");
    hard_stop(&session, job, "queued");
    let queued = format!("rest{PASTE_END}zz\n");
    session.send(&queued);
    until_unread(&session, queued.len() as i32, "queued");
    session.master = File::open("/dev/null").unwrap();
    session.resume();
    session.until_reported("EXIT Some(0)");
    session.assert_input_attributes();
    let input = String::from_utf8_lossy(&session.next_reader_input()).into_owned();
    assert_eq!(input, "zz\n");
    assert_eq!(session.report().matches("STOPPED").count(), 1);
    session.drain_input_echo();
    session.resume();
    assert!(session.wait().success());
}

/// Open a paste, interrupt, then SIGSTOP the job, type with the shell in
/// the foreground and continue the job in the background: it neither
/// exits, nor reads or writes anything there.
fn exit_waiting_in_the_background(session: &mut Session, state: &str) {
    const TYPED: usize = 84;
    let job = session.job();
    open_paste(session);
    until_unread(session, 0, &format!("{state}: paste opened"));
    kill_process_group(job, Signal::INT).unwrap();
    session.settle(Duration::from_millis(400));
    assert!(!session.report().contains("EXIT"), "{state}: no wait");
    assert!(session.parser.screen().alternate_screen(), "{state}");
    hard_stop(session, job, state);
    while session.pump(&TICK) {}
    let since = session.output.len();
    session.send(&"v".repeat(TYPED));
    until_unread(session, TYPED as i32, &format!("{state}: typed"));
    session.command("bg");
    session.settle(Duration::from_millis(500));
    let report = session.report();
    assert_eq!(report.matches("STOPPED").count(), 1, "{state}: {report}");
    assert!(!report.contains("EXIT"), "{state}: {report}");
    until_unread(
        session,
        TYPED as i32,
        &format!("{state}: read in the background"),
    );
    let held = String::from_utf8_lossy(&session.output[since..]).into_owned();
    assert_eq!(held, "", "{state}: written in the background");
}

#[test]
fn a_withdrawn_stop_leaves_input_after_a_paste_to_the_program() {
    let mut session = Session::start("job");
    let job = session.job();
    open_paste(&mut session);
    kill_process_group(job, Signal::TSTP).unwrap();
    // A continue withdraws the pending stop.
    kill_process_group(job, Signal::CONT).unwrap();
    session.settle(Duration::from_millis(200));
    session.send(&format!("{PASTE_END}zz"));
    session.until("typing after the paste", |s| s.contains("benignzz"));
    session.send(CTRL_Q);
    session.until_reported("EXIT Some(0)");
    assert!(!session.report().contains("STOPPED"));
    session.assert_restored();
    session.resume();
    assert!(session.wait().success());
}

/// The page opener starts with the signal mask trova was started
/// with, not the one it runs the interface under. Linux: the stand-in
/// `xdg-open` reads its mask from `/proc`.
#[cfg(target_os = "linux")]
#[test]
fn a_page_opens_with_the_signal_mask_trova_started_with() {
    use axum::{Json, Router, routing::get};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let prowlarr = runtime.block_on(server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id": 1, "name": "Fixture", "enable": true}])) }),
            )
            .route(
                "/api/v1/search",
                get(|| async {
                    Json(json!([{
                        "title": "Fixture Film 2025", "guid": "fixture", "indexerId": 1,
                        "protocol": "torrent", "seeders": 30,
                        "infoUrl": "https://fixture.invalid/page"
                    }]))
                }),
            ),
    ));
    let bin = tempfile::tempdir().unwrap();
    let launcher = bin.path().join("xdg-open");
    fs::write(
        &launcher,
        // The shell changes its own mask as it runs; what it execs gets
        // the mask the shell started with.
        "#!/bin/sh\nprintf '%s\\n' \"$1\" >\"$OPENED.url\"\n\
         exec grep '^SigBlk' /proc/self/status >\"$OPENED\"\n",
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.path().display());
    // SIGHUP, SIGINT, SIGTERM and SIGTSTP: bits 0, 1, 14 and 19.
    for (mode, blocked) in [("borrowed", 0u64), ("borrowed-blocking-stop", 1 << 19)] {
        let opened = bin.path().join(format!("opened-{mode}"));
        let mut session = Session::with(
            mode,
            &[
                ("PROWLARR_URL", prowlarr.url.as_ref()),
                ("PATH", path.as_ref()),
                ("OPENED", opened.as_os_str()),
            ],
        );
        session.send("fixture\r");
        session.until("the result", |s| {
            s.contains("1 of 1") && !s.contains("esc cancels")
        });
        session.send("\ro");
        let deadline = Instant::now() + DEADLINE;
        while !fs::read_to_string(&opened).is_ok_and(|r| r.ends_with('\n')) {
            assert!(
                Instant::now() < deadline,
                "{mode}: {}",
                session.diagnostic()
            );
            session.pump(&TICK);
        }
        let url = fs::read_to_string(opened.with_extension("url")).unwrap();
        assert_eq!(url, "https://fixture.invalid/page\n");
        let report = fs::read_to_string(&opened).unwrap();
        let mask = report.trim_start_matches("SigBlk:").trim();
        let mask = u64::from_str_radix(mask, 16).unwrap();
        assert_eq!(
            mask & (1 | 1 << 1 | 1 << 14 | 1 << 19),
            blocked,
            "{mode}: {report}"
        );
        session.send(CTRL_Q);
        assert!(session.wait().success(), "{}", session.diagnostic());
        session.assert_restored();
    }
}
