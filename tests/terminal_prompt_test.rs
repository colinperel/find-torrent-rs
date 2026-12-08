//! Prompts on a real pseudo-terminal. Each test re-runs this binary as a
//! child that owns the terminal in a new session and answers prompts inside
//! a multithreaded Tokio runtime, as the CLI does, so signals can land on
//! any thread. The child records answers in a report file, which survives
//! the terminal closing. Readiness is the prompt appearing: Readline draws
//! it only after taking the terminal, so keys are sent without delays.
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use find_torrent::cli::args::parse_selection;
use find_torrent::terminal::{ConfirmationAction, TerminalUi};
use nix::pty::{Winsize, openpty};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Pid, Signal, kill_process};
use rustix::termios::{LocalModes, Termios, tcgetattr, tcsetwinsize};

const CHILD: &str = "FIND_TORRENT_PROMPT_CHILD";
const REPORT: &str = "FIND_TORRENT_PROMPT_REPORT";
const CTTY: &str = "FIND_TORRENT_PROMPT_CTTY";
const ASKS: &str = "FIND_TORRENT_PROMPT_ASKS";
const NO_COLOR_FLAG: &str = "FIND_TORRENT_PROMPT_NO_COLOR_FLAG";

const SELECT: &str = "Select releases to grab";
const PROCEED: &str = "Proceed?";
const LEFT: &str = "\x1b[D";
const RIGHT: &str = "\x1b[C";
const UP: &str = "\x1b[A";
const DELETE: &str = "\x1b[3~";
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

// ── The child ─────────────────────────────────────────────────────────────

/// Runs inside the child. `prompts`: two selections and a confirmation.
/// `leave-raw`: exit with the terminal left raw, as a control.
/// `width`: the listing width before and after one selection. `session`:
/// `ASKS` selections, each with the terminal mode it left behind. `grab`:
/// the CLI's selection and confirmation loop, reporting `POST` where the
/// CLI would grab. `NO_COLOR_FLAG` set is `--no-color`.
#[test]
fn prompt_child() {
    let Ok(mode) = std::env::var(CHILD) else {
        return;
    };
    take_controlling_terminal();
    let mut report = File::create(std::env::var(REPORT).unwrap()).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let ui = TerminalUi::new(std::env::var_os(NO_COLOR_FLAG).is_some(), false);
        assert!(ui.can_prompt());
        let mut line = |text: String| {
            writeln!(report, "{text}").unwrap();
            report.flush().unwrap();
        };
        match mode.as_str() {
            "leave-raw" => {
                let mut termios = tcgetattr(std::io::stdin()).unwrap();
                termios.make_raw();
                rustix::termios::tcsetattr(
                    std::io::stdin(),
                    rustix::termios::OptionalActions::Now,
                    &termios,
                )
                .unwrap();
            }
            "width" => {
                line(format!("WIDTH {}", ui.width()));
                let _ = ui.ask_selection(5);
                line(format!("WIDTH {}", ui.width()));
            }
            "grab" => loop {
                let answer = match ui.ask_selection(5) {
                    Ok(Some(answer)) if !matches!(answer.trim(), "" | "q") => answer,
                    other => break line(format!("EXIT {other:?}")),
                };
                let Ok(picks) = parse_selection(&answer, 5) else {
                    line(format!("INVALID {answer:?}"));
                    continue;
                };
                match ui.confirm() {
                    Ok(ConfirmationAction::Proceed) => break line(format!("POST {picks:?}")),
                    Ok(ConfirmationAction::Edit) => continue,
                    other => break line(format!("CANCELLED {other:?}")),
                }
            },
            "session" => {
                let asks: usize = std::env::var(ASKS).unwrap().parse().unwrap();
                for index in 0..asks {
                    let answer = match ui.ask_selection(5) {
                        Ok(answer) => format!("{answer:?}"),
                        Err(error) => format!("Err({:?})", error.kind()),
                    };
                    line(format!("ANSWER {index} {answer} {}", terminal_mode()));
                }
            }
            _ => {
                let first = match ui.ask_selection(5) {
                    Ok(first) => first,
                    Err(error) => return line(format!("RESULT {:?}", error.kind())),
                };
                let second = ui.ask_selection(5).unwrap();
                let confirm = ui.confirm().unwrap();
                line(format!("RESULT {first:?} {second:?} {confirm:?}"));
            }
        }
        line("DONE".to_owned());
    });
    // Skip the test harness's summary, which fails on a closed terminal.
    std::process::exit(0);
}

/// A new session whose controlling terminal is the prompt's own (`slave`),
/// another terminal (a path), or none.
fn take_controlling_terminal() {
    rustix::process::setsid().unwrap();
    match std::env::var(CTTY).unwrap().as_str() {
        "none" => {}
        "slave" => rustix::process::ioctl_tiocsctty(std::io::stdin()).unwrap(),
        path => {
            let tty = File::options().read(true).write(true).open(path).unwrap();
            rustix::process::ioctl_tiocsctty(&tty).unwrap();
            // Held for the life of the process.
            std::mem::forget(tty);
        }
    }
}

fn terminal_mode() -> &'static str {
    let cooked = LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG;
    match tcgetattr(std::io::stdin()) {
        Ok(termios) if termios.local_modes.contains(cooked) => "cooked",
        Ok(_) => "raw",
        Err(_) => "gone",
    }
}

// ── The test side ─────────────────────────────────────────────────────────

/// Held while creating terminals and spawning, so no child inherits another
/// test's terminal descriptors before they are marked close-on-exec.
static SPAWN: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ctty {
    Slave,
    /// A second terminal, 88 columns wide.
    Other,
    None,
}

struct Spec {
    mode: &'static str,
    vars: Vec<(String, String)>,
    prequeued: String,
    ctty: Ctty,
    asks: usize,
    inputrc: String,
}

fn spec(mode: &'static str) -> Spec {
    Spec {
        mode,
        vars: vec![("TERM".to_owned(), "xterm".to_owned())],
        prequeued: String::new(),
        ctty: Ctty::Slave,
        asks: 1,
        inputrc: String::new(),
    }
}

impl Spec {
    fn var(mut self, name: &str, value: &str) -> Self {
        self.vars.retain(|(n, _)| n != name);
        self.vars.push((name.to_owned(), value.to_owned()));
        self
    }

    fn unset(mut self, name: &str) -> Self {
        self.vars.retain(|(n, _)| n != name);
        self
    }

    fn vars(self, pairs: &[(&str, &str)]) -> Self {
        pairs.iter().fold(self, |spec, (n, v)| spec.var(n, v))
    }

    fn asks(mut self, asks: usize) -> Self {
        self.asks = asks;
        self
    }

    fn ctty(mut self, ctty: Ctty) -> Self {
        self.ctty = ctty;
        self
    }

    fn prequeue(mut self, keys: &str) -> Self {
        self.prequeued = keys.to_owned();
        self
    }

    fn inputrc(mut self, text: &str) -> Self {
        self.inputrc = text.to_owned();
        self
    }

    /// The child sees only these variables, a synthetic inputrc, and no
    /// home directory, never the developer's own settings.
    fn start(self) -> Session {
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report");
        let inputrc = dir.path().join("inputrc");
        fs::write(&inputrc, &self.inputrc).unwrap();
        let guard = SPAWN.lock().unwrap_or_else(|e| e.into_inner());
        let (master, slave) = terminal(100);
        let other = (self.ctty == Ctty::Other).then(|| terminal(88));
        let ctty = match (&other, self.ctty) {
            (Some((_, tty)), _) => rustix::termios::ttyname(tty, Vec::new())
                .unwrap()
                .into_string()
                .unwrap(),
            (None, Ctty::None) => "none".to_owned(),
            (None, _) => "slave".to_owned(),
        };
        let initial = tcgetattr(&slave).unwrap();
        let mut writer = master;
        writer.write_all(self.prequeued.as_bytes()).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["prompt_child", "--exact", "--nocapture", "--test-threads=1"])
            .env_clear()
            .env(CHILD, self.mode)
            .env(REPORT, &report)
            .env(CTTY, ctty)
            .env(ASKS, self.asks.to_string())
            .env("INPUTRC", &inputrc)
            .envs(self.vars)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()))
            .spawn()
            .unwrap();
        drop(guard);
        let output = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reader = writer.try_clone().unwrap();
        let (sink, stopped) = (output.clone(), stop.clone());
        std::thread::spawn(move || drain(reader, &sink, &stopped));
        Session {
            writer: Some(writer),
            slave,
            initial,
            output,
            stop,
            child,
            report,
            other,
            _dir: dir,
        }
    }
}

/// A terminal pair, both ends close-on-exec. Call with `SPAWN` held.
fn terminal(columns: u16) -> (File, File) {
    let size = Winsize {
        ws_row: 24,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let pty = openpty(Some(&size), None).unwrap();
    fcntl_setfd(&pty.master, FdFlags::CLOEXEC).unwrap();
    fcntl_setfd(&pty.slave, FdFlags::CLOEXEC).unwrap();
    (File::from(pty.master), File::from(pty.slave))
}

/// Collect terminal output until the terminal closes or the test hangs it
/// up; the descriptor is dropped on return.
fn drain(mut reader: File, sink: &Mutex<Vec<u8>>, stop: &AtomicBool) {
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: 20_000_000,
    };
    let mut chunk = [0; 4096];
    while !stop.load(Ordering::SeqCst) {
        let mut fds = [PollFd::new(&reader, PollFlags::IN)];
        if poll(&mut fds, Some(&tick)).unwrap_or(0) == 0 {
            continue;
        }
        match reader.read(&mut chunk) {
            Ok(n) if n > 0 => sink.lock().unwrap().extend_from_slice(&chunk[..n]),
            _ => return,
        }
    }
}

struct Session {
    writer: Option<File>,
    slave: File,
    initial: Termios,
    output: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
    child: Child,
    report: PathBuf,
    other: Option<(File, File)>,
    _dir: tempfile::TempDir,
}

struct Finished {
    status: ExitStatus,
    report: String,
    output: String,
    /// The prompt's terminal is back in the modes it started with.
    restored: bool,
}

const DEADLINE: Duration = Duration::from_secs(20);

impl Session {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
    }

    /// Wait until `needle` has appeared `count` times.
    fn wait_for(&self, needle: &str, count: usize) {
        let deadline = Instant::now() + DEADLINE;
        while self.text().matches(needle).count() < count {
            assert!(
                Instant::now() < deadline,
                "no {needle:?} in {:?}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Type `keys`. Errors are ignored: the child may have finished, and
    /// its report says what it read.
    fn send(&mut self, keys: &str) {
        let writer = self.writer.as_mut().unwrap();
        let _ = writer.write_all(keys.as_bytes());
    }

    /// Wait until the output satisfies `done`.
    fn wait_until(&self, what: &str, done: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !done(&self.text()) {
            assert!(Instant::now() < deadline, "no {what} in {:?}", self.text());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Send keys once the `count`th `prompt` is up.
    fn answer(&mut self, prompt: &str, count: usize, keys: &str) {
        self.wait_for(prompt, count);
        self.send(keys);
    }

    fn signal(&self, signal: Signal) {
        kill_process(Pid::from_child(&self.child), signal).unwrap();
    }

    fn resize(&self, columns: u16) {
        let size = rustix::termios::Winsize {
            ws_row: 24,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(self.writer.as_ref().unwrap(), size).unwrap();
    }

    /// Close the terminal's master side, as when a terminal window closes.
    fn hang_up(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.writer = None;
    }

    fn finish(mut self) -> Finished {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("child still running: {:?}", self.text());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // macOS revokes the terminal's slave side once the session leader
        // exits; its master side reports the same, shared modes.
        let now = tcgetattr(&self.slave).or_else(|error| match &self.writer {
            Some(master) if cfg!(target_os = "macos") => tcgetattr(master),
            _ => Err(error),
        });
        // PENDIN is the kernel's own note to reprint queued input, not a
        // mode a program sets.
        let local = |termios: &Termios| termios.local_modes - LocalModes::PENDIN;
        let restored = now.is_ok_and(|now| {
            local(&now) == local(&self.initial)
                && now.input_modes == self.initial.input_modes
                && now.output_modes == self.initial.output_modes
        });
        // Let the reader collect the last output.
        std::thread::sleep(Duration::from_millis(50));
        Finished {
            status,
            report: fs::read_to_string(&self.report).unwrap_or_default(),
            output: self.text(),
            restored,
        }
    }
}

impl Finished {
    /// A clean exit that reported `line`, with the terminal restored.
    fn expect(&self, line: &str) {
        assert!(self.status.success(), "{:?}\n{}", self.status, self.output);
        assert!(self.restored, "terminal modes not restored");
        assert!(
            self.report.lines().any(|l| l == line),
            "no {line:?} in {:?}\n{:?}",
            self.report,
            self.output
        );
    }
}

/// The restoration check sees a terminal left raw.
#[test]
fn terminal_mode_check_detects_a_raw_terminal() {
    let finished = spec("leave-raw").start().finish();
    assert!(finished.status.success());
    assert!(finished.report.contains("DONE"));
    assert!(!finished.restored);
}

// ── Editing ───────────────────────────────────────────────────────────────

fn edited(spec: Spec) -> Finished {
    let mut session = spec.start();
    // 1-3,5 → (4 left, backspace) -3,5 → x-3,5 → (2 right, delete) x-35
    session.answer(
        SELECT,
        1,
        &format!("1-3,5{LEFT}{LEFT}{LEFT}{LEFT}\x7fx{RIGHT}{RIGHT}{DELETE}\r"),
    );
    // Recall it, then edit both ends: Ctrl-A y, Ctrl-E z.
    session.answer(SELECT, 2, &format!("{UP}\x01y\x05z\r"));
    session.answer(PROCEED, 1, "y\r");
    session.finish()
}

/// The reference (libedit through Python's readline) gives the same answers
/// on every terminal. Without escapes, editing emits none.
#[test]
fn prompts_edit_lines_and_recall_history_on_every_terminal() {
    for (vars, escapes) in [
        (&[("TERM", "xterm")][..], true),
        (&[("TERM", "dumb")], false),
        (&[("TERM", "xterm"), ("TTY_COMPATIBLE", "0")], false),
    ] {
        let finished = edited(spec("prompts").vars(vars));
        finished.expect(r#"RESULT Some("x-35") Some("yx-35z") Proceed"#);
        if !escapes {
            assert!(
                !finished.output.contains('\x1b'),
                "{vars:?}: {:?}",
                finished.output
            );
        }
    }
}

/// Editing uses standard input and output even when the controlling
/// terminal is another one, which stays untouched.
#[test]
fn prompts_edit_on_the_standard_streams_not_the_controlling_terminal() {
    for ctty in [Ctty::Other, Ctty::None] {
        let finished = edited(spec("prompts").ctty(ctty));
        finished.expect(r#"RESULT Some("x-35") Some("yx-35z") Proceed"#);
    }
    let mut session = spec("session").ctty(Ctty::Other).start();
    session.answer(SELECT, 1, "4\r");
    let other = session.other.take().unwrap();
    let finished = session.finish();
    finished.expect(r#"ANSWER 0 Some("4") cooked"#);
    // Nothing was written there (it may report a hang-up, as the session
    // that owned it has ended).
    let mut fds = [PollFd::new(&other.0, PollFlags::IN)];
    if poll(&mut fds, Some(&Timespec::default())).unwrap() > 0 {
        let mut buf = [0u8; 256];
        let read = (&other.0).read(&mut buf).unwrap_or(0);
        assert_eq!(read, 0, "{:?}", String::from_utf8_lossy(&buf[..read]));
    }
}

#[test]
fn insertion_mid_line_and_recall_match_the_reference() {
    for term in ["xterm", "dumb"] {
        let mut session = spec("prompts").var("TERM", term).start();
        session.answer(SELECT, 1, &format!("15{LEFT}2\r"));
        session.answer(SELECT, 2, &format!("{UP}\r"));
        session.answer(PROCEED, 1, "y\r");
        session
            .finish()
            .expect(r#"RESULT Some("125") Some("125") Proceed"#);
    }
}

#[test]
fn input_wrapping_past_the_margin_edits_in_place() {
    let mut session = spec("prompts").start();
    let long = "1".repeat(60);
    session.answer(SELECT, 1, &format!("{long}\x01,{}2\r", RIGHT.repeat(60)));
    session.answer(SELECT, 2, "\r");
    session.answer(PROCEED, 1, "n\r");
    session
        .finish()
        .expect(&format!(r#"RESULT Some(",{long}2") None Cancel"#));
}

/// Answers the reference gives for kill, transpose, word, and Tab keys, on
/// terminals with and without capabilities.
#[test]
fn editing_keys_match_the_reference() {
    let cases = [
        ("1,3\x17\r", r#"Some("1,")"#),
        ("1-3,5\x17\r", r#"Some("1-3,")"#),
        ("1, 3\x17\r", r#"Some("1,")"#),
        ("a  \x17\r", "None"),
        (&format!("23{LEFT}\x15\r"), "None"),
        ("12\x14\r", r#"Some("21")"#),
        ("1,23\x1bbx\r", r#"Some("1,x23")"#),
        ("ab cd\x01\x1bfx\r", r#"Some("abx cd")"#),
        ("1-3,5\x1b\x7f\r", r#"Some("1-3,")"#),
        (&format!("1,2{LEFT}\x0b\r"), r#"Some("1,")"#),
        ("1\t2\r", r#"Some("1\t2")"#),
        ("\x1b\x03", "Err(Interrupted)"),
        ("4\r", r#"Some("4")"#),
    ];
    for term in ["xterm", "dumb"] {
        let mut session = spec("session").var("TERM", term).asks(cases.len()).start();
        for (index, (keys, _)) in cases.iter().enumerate() {
            session.answer(SELECT, index + 1, keys);
        }
        let finished = session.finish();
        for (index, (_, expected)) in cases.iter().enumerate() {
            finished.expect(&format!("ANSWER {index} {expected} cooked"));
        }
    }
}

/// Readline handles characters, not bytes, in a UTF-8 locale.
#[test]
fn multibyte_input_edits_by_character() {
    let locale = if cfg!(target_os = "macos") {
        "en_US.UTF-8"
    } else {
        "C.UTF-8"
    };
    let mut session = spec("session").var("LC_ALL", locale).start();
    session.answer(SELECT, 1, &format!("é{LEFT}x\r"));
    session.finish().expect(r#"ANSWER 0 Some("xé") cooked"#);
}

#[test]
fn prompts_are_styled_like_the_reference() {
    const STYLED: &str = "\x1b[1mSelect releases to grab\x1b[0m\x1b[1;2m (1-5, ranges or 'all'; Enter or q exits): \x1b[0m";
    for (vars, styled) in [
        (&[("TERM", "xterm")][..], true),
        (&[("TERM", "xterm"), ("NO_COLOR", "1")], true),
        (&[("TERM", "xterm"), ("TTY_COMPATIBLE", "0")], false),
        (&[("TERM", "dumb")], false),
    ] {
        let mut session = spec("prompts").vars(vars).start();
        session.answer(SELECT, 1, "\x04");
        session.answer(SELECT, 2, "\x04");
        session.answer(PROCEED, 1, "\x04");
        let finished = session.finish();
        finished.expect("RESULT None None Cancel");
        assert_eq!(
            finished.output.contains(STYLED),
            styled,
            "{vars:?}: {:?}",
            finished.output
        );
        if !styled {
            assert!(
                !finished.output.contains('\x1b'),
                "{vars:?}: {:?}",
                finished.output
            );
        }
    }
}

// ── Input timing ──────────────────────────────────────────────────────────

/// Keys sent the moment the prompt shows are read raw: Ctrl-W is Readline's
/// word kill (leaving `1,`), not the terminal's (which would erase it all).
#[test]
fn prompts_read_raw_input_as_soon_as_they_appear() {
    let mut session = spec("session").asks(2).start();
    session.answer(SELECT, 1, "1,3\x17\r");
    session.answer(SELECT, 2, &format!("2{LEFT}\x7f\r"));
    let finished = session.finish();
    finished.expect(r#"ANSWER 0 Some("1,") cooked"#);
    finished.expect(r#"ANSWER 1 Some("2") cooked"#);
}

#[test]
fn typed_ahead_answers_carry_across_prompts() {
    for term in ["dumb", "xterm"] {
        // Typed before the program reads the terminal at all.
        let finished = spec("prompts")
            .var("TERM", term)
            .prequeue("zzz\n2\nmaybe\ny\n")
            .start()
            .finish();
        finished.expect(r#"RESULT Some("zzz") Some("2") Proceed"#);
        assert!(
            finished
                .output
                .contains("Enter y to proceed, e to edit, or n to cancel.")
        );
        // Typed in one burst at the first prompt.
        let mut session = spec("prompts").var("TERM", term).start();
        session.answer(SELECT, 1, "1\r2\ry\r");
        session
            .finish()
            .expect(r#"RESULT Some("1") Some("2") Proceed"#);
    }
}

/// A paste of a selection and a `y` on separate lines stays one edit until
/// a real Enter, even when the user's inputrc turns paste protection off and
/// when the terminal's paste markers arrive in pieces.
#[test]
fn bracketed_paste_never_submits_before_enter() {
    for inputrc in ["", "set enable-bracketed-paste off\n"] {
        for split in [false, true] {
            let mut session = spec("prompts").inputrc(inputrc).start();
            session.wait_for(SELECT, 1);
            // The terminal was asked to mark pastes.
            assert!(session.text().contains("\x1b[?2004h"), "{inputrc:?}");
            if split {
                for piece in ["\x1b[20", "0~1\ry", "\r\x1b[2", "01~"] {
                    session.send(piece);
                    std::thread::sleep(Duration::from_millis(100));
                }
            } else {
                session.send(&format!("{PASTE_START}1\ry\r{PASTE_END}"));
            }
            // The pasted text is drawn after the first prompt, and no second
            // prompt follows until Enter.
            session.wait_until("the pasted text", |text| {
                text.rsplit_once("exits): ")
                    .is_some_and(|(_, typed)| typed.contains('1') && typed.contains('y'))
            });
            assert_eq!(
                session.text().matches(SELECT).count(),
                1,
                "{:?}",
                session.text()
            );
            session.send("\r");
            session.answer(SELECT, 2, "\r");
            session.answer(PROCEED, 1, "n\r");
            session
                .finish()
                .expect(r#"RESULT Some("1\ny") None Cancel"#);
        }
    }
}

/// Paste the selection and a `y` as one paste in the `grab` loop: nothing is
/// submitted until a real Enter, which submits both lines as one invalid
/// answer, so nothing is grabbed.
fn paste_selection_and_yes(spec: Spec, what: &str) {
    let mut session = spec.start();
    session.wait_for(SELECT, 1);
    assert!(
        session.text().contains("\x1b[?2004h"),
        "{what}: the terminal was not asked to mark pastes"
    );
    session.send(&format!("{PASTE_START}1\ry\r{PASTE_END}"));
    session.wait_until("the pasted text", |text| {
        text.rsplit_once("exits): ")
            .is_some_and(|(_, typed)| typed.contains('1') && typed.contains('y'))
    });
    assert_eq!(session.text().matches(SELECT).count(), 1, "{what}");
    assert!(!session.text().contains(PROCEED), "{what}");
    session.send("\r");
    session.answer(SELECT, 2, "q\r");
    let finished = session.finish();
    finished.expect(r#"INVALID "1\ny""#);
    assert!(
        !finished.report.contains("POST"),
        "{what}: {:?}",
        finished.report
    );
}

/// Turning color off is not turning escapes off: with `--no-color`, with
/// `NO_COLOR`, and with no `TERM` at all, a terminal that takes escapes is
/// asked to mark pastes, and a pasted selection and `y` grab nothing.
#[test]
fn color_settings_keep_paste_protection() {
    let cases = [
        ("color", spec("grab")),
        ("--no-color", spec("grab").var(NO_COLOR_FLAG, "1")),
        ("NO_COLOR", spec("grab").var("NO_COLOR", "1")),
        (
            "both",
            spec("grab").var(NO_COLOR_FLAG, "1").var("NO_COLOR", "1"),
        ),
        ("no TERM", spec("grab").unset("TERM")),
    ];
    for (what, spec) in cases {
        paste_selection_and_yes(spec, what);
    }
}

/// An inputrc that binds the paste-start marker, or a prefix of it, to
/// Enter or to a macro typing an answer still cannot make a paste submit.
#[test]
fn inputrc_bindings_cannot_make_a_paste_submit() {
    for inputrc in [
        "\"\\e[200~\": accept-line\n",
        "\"\\e[200~\": \"1\\ry\\r\"\n",
        "\"\\e[2\": accept-line\n",
        "\"\\e[\": \"1\\ry\\r\"\n",
        "set enable-bracketed-paste off\n\"\\e[200~\": accept-line\n",
    ] {
        paste_selection_and_yes(spec("grab").inputrc(inputrc), inputrc);
    }
}

/// A terminal without escapes (`TERM=dumb`, or escapes turned off) cannot
/// be asked to mark pastes, and is sent no escape sequences at all. A paste
/// then reaches the program as the same bytes as typing ahead, so a pasted
/// selection and `y` answer both prompts, as typed answers do; the
/// reference behaves the same there.
#[test]
fn pastes_on_terminals_without_escapes_are_typing() {
    for spec in [
        spec("grab").var("TERM", "dumb"),
        spec("grab").var("TTY_COMPATIBLE", "0"),
    ] {
        let mut session = spec.start();
        session.wait_for(SELECT, 1);
        session.send("1\ry\r");
        let finished = session.finish();
        finished.expect("POST [0]");
        assert!(!finished.output.contains('\x1b'), "{:?}", finished.output);
    }
}

// ── End of input ──────────────────────────────────────────────────────────

#[test]
fn ctrl_d_on_an_empty_line_leaves_every_prompt() {
    let mut session = spec("prompts").var("TERM", "dumb").start();
    session.answer(SELECT, 1, "\x04");
    session.answer(SELECT, 2, "\x04");
    session.answer(PROCEED, 1, "\x04");
    session.finish().expect("RESULT None None Cancel");
}

/// Ctrl-D typed before the program takes the terminal is the terminal's
/// end-of-file character, consumed by the kernel's line editing. Raw reads
/// then see it as macOS leaves it (Ctrl-D, end of input on an empty line)
/// or as Linux does (a NUL byte, which Readline binds to set-mark).
#[test]
fn ctrl_d_queued_before_the_prompt_follows_the_kernel() {
    let mut session = spec("session").prequeue("\x04").start();
    session.answer(SELECT, 1, "7\r");
    let finished = session.finish();
    if cfg!(target_os = "linux") {
        finished.expect(r#"ANSWER 0 Some("7") cooked"#);
    } else {
        finished.expect("ANSWER 0 None cooked");
    }
}

/// Without a controlling terminal, closing the terminal is end of input at
/// every remaining prompt; with one, the kernel's SIGHUP ends the process
/// unless the prompt has already seen end of input.
#[test]
fn closing_the_terminal_ends_input() {
    let mut session = spec("session").ctty(Ctty::None).asks(2).start();
    session.wait_for(SELECT, 1);
    session.send("12");
    session.wait_for("12", 1);
    session.hang_up();
    let finished = session.finish();
    assert!(finished.status.success(), "{:?}", finished.status);
    assert!(
        finished.report.starts_with("ANSWER 0 None"),
        "{:?}",
        finished.report
    );
    assert!(finished.report.ends_with("DONE\n"), "{:?}", finished.report);

    // Linux wakes the reader with an error before it sends SIGHUP, so the
    // prompt may see end of input first.
    let mut session = spec("session").start();
    session.wait_for(SELECT, 1);
    session.hang_up();
    let finished = session.finish();
    let ended = finished.status.success() && finished.report.starts_with("ANSWER 0 None");
    assert!(
        finished.status.signal() == Some(Signal::HUP.as_raw()) || ended,
        "{:?} {:?}",
        finished.status,
        finished.report
    );
}

// ── Signals ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug)]
enum Moment {
    /// Waiting at an empty prompt.
    Idle,
    /// With text typed.
    Typing,
    /// Inside a paste whose end marker has not arrived.
    Pasting,
}

const MOMENTS: [Moment; 3] = [Moment::Idle, Moment::Typing, Moment::Pasting];

fn reach(session: &mut Session, moment: Moment) {
    session.wait_for(SELECT, 1);
    match moment {
        Moment::Idle => {}
        Moment::Typing => {
            session.send("12");
            session.wait_for("12", 1);
        }
        Moment::Pasting => {
            session.send(&format!("{PASTE_START}1\r"));
            // Nothing is drawn mid-paste; give Readline time to read it.
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// SIGINT from the keyboard or another process interrupts the prompt, which
/// the caller sees as `Interrupted`; the terminal is restored and the next
/// prompt works.
#[test]
fn interrupts_end_the_prompt_and_restore_the_terminal() {
    for moment in MOMENTS {
        for keyboard in [true, false] {
            let mut session = spec("session").asks(2).start();
            reach(&mut session, moment);
            if keyboard {
                session.send("\x03");
            } else {
                session.signal(Signal::INT);
            }
            session.answer(SELECT, 2, "5\r");
            let finished = session.finish();
            finished.expect("ANSWER 0 Err(Interrupted) cooked");
            finished.expect(r#"ANSWER 1 Some("5") cooked"#);
        }
    }
}

/// SIGTERM, SIGHUP, and SIGQUIT at any point restore the terminal and then
/// end the process by the same signal.
#[test]
fn termination_signals_restore_the_terminal_and_end_the_process() {
    for signal in [Signal::TERM, Signal::HUP, Signal::QUIT] {
        for moment in MOMENTS {
            let mut session = spec("session").start();
            reach(&mut session, moment);
            session.signal(signal);
            let finished = session.finish();
            assert_eq!(
                finished.status.signal(),
                Some(signal.as_raw()),
                "{signal:?} {moment:?}: {:?}",
                finished.output
            );
            assert!(finished.restored, "{signal:?} {moment:?}");
            assert!(finished.report.is_empty(), "{:?}", finished.report);
        }
    }
}

// ── Session state ─────────────────────────────────────────────────────────

/// History and terminal modes survive interrupted and ended prompts: an
/// interrupted line is not remembered, repeats are stored once.
#[test]
fn session_state_survives_interrupts_and_end_of_input() {
    let steps = [
        (format!("15{LEFT}2\r"), r#"Some("125")"#),
        ("9\x03".to_owned(), "Err(Interrupted)"),
        (format!("{UP}\r"), r#"Some("125")"#),
        ("\x04".to_owned(), "None"),
        ("7\r".to_owned(), r#"Some("7")"#),
        (format!("{UP}{UP}\r"), r#"Some("125")"#),
        (format!("{UP}{UP}{UP}\r"), r#"Some("125")"#),
    ];
    for term in ["xterm", "dumb"] {
        let mut session = spec("session").var("TERM", term).asks(steps.len()).start();
        for (index, (keys, _)) in steps.iter().enumerate() {
            session.answer(SELECT, index + 1, keys);
        }
        let finished = session.finish();
        for (index, (_, expected)) in steps.iter().enumerate() {
            finished.expect(&format!("ANSWER {index} {expected} cooked"));
        }
    }
}

// ── Geometry ──────────────────────────────────────────────────────────────

/// The listing follows the window of the standard streams, also when the
/// controlling terminal is a different, 88-column one that never resizes.
#[test]
fn listing_width_follows_the_standard_streams() {
    for ctty in [Ctty::Slave, Ctty::Other, Ctty::None] {
        let mut session = spec("width").ctty(ctty).start();
        session.wait_for(SELECT, 1);
        session.resize(50);
        session.send("\r");
        let finished = session.finish();
        finished.expect("WIDTH 100");
        finished.expect("WIDTH 50");
    }
}

/// The screen a terminal without reflow (like xterm) shows for `output`,
/// when it narrows to `columns` after the first `before` bytes.
fn screen(output: &[u8], before: usize, columns: u16) -> vt100::Screen {
    let size = |n: u16| NonZeroU16::new(n).unwrap();
    let mut parser = vt100::Parser::new(size(24), size(100), 0);
    parser.process(&output[..before]);
    parser.set_size(size(24), size(columns));
    parser.process(&output[before..]);
    parser.screen().clone()
}

/// The prompt's rows on `screen`, from its first row to the last row in
/// use, and the cursor relative to the first.
fn prompt_rows(screen: &vt100::Screen, columns: u16) -> (Vec<String>, (u16, u16)) {
    let rows: Vec<String> = screen.rows(0, columns).collect();
    let first = rows.iter().position(|row| row.starts_with(SELECT));
    let Some(first) = first else {
        return (rows, (u16::MAX, u16::MAX));
    };
    let last = rows.iter().rposition(|row| !row.is_empty()).unwrap();
    let (row, column) = screen.cursor_position();
    let row = row.wrapping_sub(u16::try_from(first).unwrap());
    (rows[first..=last].to_vec(), (row, column))
}

/// A terminal emulator shows the prompt and answer in place, with the
/// cursor where typing goes, after the window narrows mid-answer and the
/// answer is edited.
#[test]
fn resizing_during_input_keeps_the_screen_and_cursor_in_place() {
    const PROMPT: &str = "Select releases to grab (1-5, ranges or 'all'; Enter or q exits): ";
    let typed: String = "1234567890".repeat(8) + "abcde";
    assert_eq!((PROMPT.len(), typed.len()), (66, 85));
    let wrap = |text: &str, columns: usize| -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        chars
            .chunks(columns)
            .map(|row| row.iter().collect())
            .collect()
    };
    let output = |session: &Session| session.output.lock().unwrap().clone();
    let settle =
        |session: &Session, before: Option<usize>, columns: u16, rows: &[String], cursor| {
            let deadline = Instant::now() + DEADLINE;
            loop {
                let bytes = output(session);
                let shown = prompt_rows(
                    &screen(&bytes, before.unwrap_or(bytes.len()), columns),
                    columns,
                );
                if shown.0 == rows && shown.1 == cursor {
                    return bytes.len();
                }
                assert!(
                    Instant::now() < deadline,
                    "{shown:?}, not {rows:?} {cursor:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    let mut session = spec("session").start();
    session.wait_for(SELECT, 1);
    session.send(&typed);
    let line = format!("{PROMPT}{typed}");
    let before = settle(&session, None, 100, &wrap(&line, 100), (1, 51));

    session.resize(48);
    settle(&session, Some(before), 48, &wrap(&line, 48), (3, 7));

    session.send(&format!("{}x", LEFT.repeat(9)));
    let edited = format!("{PROMPT}{}x{}", &typed[..76], &typed[76..]);
    settle(&session, Some(before), 48, &wrap(&edited, 48), (2, 47));

    session.send("\r");
    let answer = format!("{}x{}", &typed[..76], &typed[76..]);
    session
        .finish()
        .expect(&format!("ANSWER 0 Some({answer:?}) cooked"));
}

/// Resizing mid-line, including to zero columns or with `COLUMNS=0`, keeps
/// editing correct.
#[test]
fn resizing_during_input_keeps_editing_correct() {
    for (columns, vars) in [
        (50, &[][..]),
        (0, &[]),
        (0, &[("COLUMNS", "0")]),
        (100, &[("COLUMNS", "0")]),
    ] {
        let mut session = spec("session").vars(vars).start();
        session.wait_for(SELECT, 1);
        session.send("1-3,5");
        session.wait_for("1-3,5", 1);
        session.resize(columns);
        session.send(&format!(
            "{LEFT}{LEFT}{LEFT}{LEFT}\x7fx{RIGHT}{RIGHT}{DELETE}\x01{RIGHT}\r"
        ));
        session.finish().expect(r#"ANSWER 0 Some("x-35") cooked"#);
    }
}
