//! Prompts on a real pseudo-terminal. Each test re-runs this binary as a
//! child that owns the terminal in a new session and, from its real `main`
//! like the program, enters `readline_ffi::standalone` before any other
//! thread exists, then answers prompts inside a multithreaded Tokio
//! runtime, as the CLI does, so signals can land on any thread. Like the
//! program, the child edits with GNU Readline in prompt children of the
//! `trova` binary. It records answers in a report file, which
//! survives the terminal closing. Readiness is the prompt appearing:
//! Readline draws it only after taking the terminal, so keys are sent
//! without delays.
//!
//! The test harness's own threads would break the child's precondition, so
//! this target has `harness = false`: `main` runs the child, or the tests
//! listed in [`TESTS`] with a small runner of its own.
#![cfg(unix)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nix::pty::{Winsize, openpty};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{FdFlags, fcntl_setfd, retry_on_intr};
use rustix::process::{Pid, Signal, kill_process};
use rustix::termios::{LocalModes, Termios, tcgetattr, tcsetwinsize};
use trova::cli::parse_selection;
use trova::terminal::{ConfirmationAction, Terminal, TerminalUi, install_line_editor};

const CHILD: &str = "TROVA_PROMPT_CHILD";
const REPORT: &str = "TROVA_PROMPT_REPORT";
const CTTY: &str = "TROVA_PROMPT_CTTY";
#[cfg(target_os = "macos")]
const TTY_ALIAS: &str = "TROVA_PROMPT_TTY_ALIAS";
const ASKS: &str = "TROVA_PROMPT_ASKS";
const NO_COLOR_FLAG: &str = "TROVA_PROMPT_NO_COLOR_FLAG";
/// Signal numbers, comma-separated, blocked on every thread.
const BLOCK_ALL: &str = "TROVA_PROMPT_BLOCK_ALL";
/// Signal numbers blocked on the prompt's thread alone.
const BLOCK_PROMPT: &str = "TROVA_PROMPT_BLOCK_PROMPT";
/// After `grab`, read one line from the terminal as the next program would.
const THEN_READ: &str = "TROVA_PROMPT_THEN_READ";
/// The mode the `job` fixture runs as its job; `session` if unset.
const JOB_MODE: &str = "TROVA_PROMPT_JOB_MODE";
/// Set to `catch`: the program catches SIGCONT with a handler that notes
/// it ran (reported as `CONT CAUGHT`).
const CONT: &str = "TROVA_PROMPT_CONT";
/// Once the program is done, report whether the signals `BLOCK_ALL` lists
/// are still blocked on the original thread (`MASK kept`), then unblock
/// them, as a caller that blocked a stop takes it afterwards.
const UNBLOCK_AFTER: &str = "TROVA_PROMPT_UNBLOCK_AFTER";

const SELECT: &str = "Select releases to grab";
const PROCEED: &str = "Proceed?";
const LEFT: &str = "\x1b[D";
const RIGHT: &str = "\x1b[C";
const UP: &str = "\x1b[A";
const DELETE: &str = "\x1b[3~";
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

// ── The child ─────────────────────────────────────────────────────────────

fn main() -> ExitCode {
    match std::env::var(CHILD) {
        Ok(mode) => fixture(&mode),
        Err(_) => run_tests(),
    }
}

/// The child, from `main` on the original thread. `prompts`: two
/// selections and a confirmation. `leave-raw`: exit with the terminal left
/// raw, as a control. `width`: the listing width before and after one
/// selection. `session`: `ASKS` selections, each with the terminal mode it
/// left behind. `grab`: the CLI's selection and confirmation loop,
/// reporting `POST` where the CLI would grab. `job`: a job-control shell
/// running `JOB_MODE` as its foreground job. `NO_COLOR_FLAG` set is
/// `--no-color`; `BLOCK_ALL` blocks signals on this thread before the
/// program starts, and so on every thread, and `BLOCK_PROMPT` on the
/// prompt's thread; `CONT` sets SIGCONT's disposition; `THEN_READ` reads on
/// after `grab`; `UNBLOCK_AFTER` unblocks at the end.
fn fixture(mode: &str) -> ! {
    take_controlling_terminal();
    // Only after the synthetic slave has become our controlling terminal.
    #[cfg(target_os = "macos")]
    if let Ok(streams) = std::env::var(TTY_ALIAS) {
        if streams.contains("in") {
            nix::unistd::dup2_stdin(File::open("/dev/tty").unwrap()).unwrap();
        }
        if streams.contains("out") {
            let output = File::options().write(true).open("/dev/tty").unwrap();
            nix::unistd::dup2_stdout(output).unwrap();
        }
    }
    if mode == "job" {
        run_job();
        std::process::exit(0);
    }
    if mode == "late-start" {
        let result = std::thread::spawn(|| {
            readline_ffi::standalone(env!("CARGO_BIN_EXE_trova"), |_| {
                panic!("program ran despite late startup")
            })
        })
        .join()
        .unwrap();
        assert!(result.is_err());
        append_report_line(&open_report(), "REFUSED");
        std::process::exit(0);
    }
    block_signals(BLOCK_ALL);
    let caught = cont_disposition();
    let mode = mode.to_owned();
    readline_ffi::standalone(env!("CARGO_BIN_EXE_trova"), move |editor| {
        if let Some(editor) = editor {
            install_readline(editor);
        }
        program(&mode);
    })
    .expect("start prompt fixture");
    let report = open_report();
    if caught.is_some_and(|caught| caught.load(Ordering::SeqCst)) {
        append_report_line(&report, "CONT CAUGHT");
    }
    if std::env::var_os(UNBLOCK_AFTER).is_some() {
        let set = signal_set(BLOCK_ALL);
        let mask = nix::sys::signal::SigSet::thread_get_mask().unwrap();
        let kept = set.iter().all(|signal| mask.contains(signal));
        append_report_line(&report, if kept { "MASK kept" } else { "MASK lost" });
        // A stop pending for this caller takes effect here.
        nix::sys::signal::pthread_sigmask(
            nix::sys::signal::SigmaskHow::SIG_UNBLOCK,
            Some(&set),
            None,
        )
        .unwrap();
        append_report_line(&report, "UNBLOCKED");
    }
    std::process::exit(0);
}

fn open_report() -> File {
    File::options()
        .create(true)
        .append(true)
        .open(std::env::var(REPORT).unwrap())
        .unwrap()
}

/// Append the text and newline together so the job and shell cannot
/// splice their records if the job stops while reporting.
fn append_report_line(report: &File, line: &str) {
    let record = format!("{line}\n");
    let written = retry_on_intr(|| rustix::io::write(report, record.as_bytes())).unwrap();
    assert_eq!(written, record.len(), "short report append");
}

/// SIGCONT caught by a handler that sets the flag returned. (Ignoring it
/// takes `unsafe`, which this package forbids; a signal blocked on every
/// thread is no more visible to the program than an ignored one.)
fn cont_disposition() -> Option<Arc<AtomicBool>> {
    (std::env::var(CONT).as_deref() == Ok("catch")).then(|| {
        let caught = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(Signal::CONT.as_raw(), caught.clone()).unwrap();
        caught
    })
}

/// The program, on the thread `standalone` started.
fn program(mode: &str) {
    let report = open_report();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // The workers exist; this blocks only on the thread that prompts.
    block_signals(BLOCK_PROMPT);
    runtime.block_on(async move {
        let ui = TerminalUi::new(std::env::var_os(NO_COLOR_FLAG).is_some(), false);
        assert!(ui.can_prompt());
        let line = |text: String| append_report_line(&report, &text);
        match mode {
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
            "grab" => {
                loop {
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
                }
                if std::env::var_os(THEN_READ).is_some() {
                    let mut next = String::new();
                    std::io::stdin().read_line(&mut next).unwrap();
                    line(format!("NEXT {next:?}"));
                }
            }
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
}

/// The signals listed in the variable `name`, comma-separated numbers.
fn signal_set(name: &str) -> nix::sys::signal::SigSet {
    std::env::var(name)
        .unwrap_or_default()
        .split(',')
        .filter(|number| !number.is_empty())
        .map(|number| nix::sys::signal::Signal::try_from(number.parse::<i32>().unwrap()).unwrap())
        .collect()
}

/// Block the signals listed in the variable `name` on this thread (and the
/// threads it starts later).
fn block_signals(name: &str) {
    let set = signal_set(name);
    nix::sys::signal::pthread_sigmask(nix::sys::signal::SigmaskHow::SIG_BLOCK, Some(&set), None)
        .unwrap();
}

/// Edit with GNU Readline as the program does; this process plays the
/// program, which owns its signal handling.
fn install_readline(editor: readline_ffi::Editor) {
    install_line_editor(move |prompt: &str, terminal: &Terminal| {
        let name = terminal.name.as_deref().filter(|_| terminal.escapes);
        editor.read_line(prompt, name, terminal.escapes)
    });
}

/// Like a job-control shell: run `session` in its own process group as the
/// terminal's foreground job, record the terminal's mode when the job
/// stops, and continue it in the foreground.
fn run_job() {
    use rustix::process::{WaitOptions, getpgrp, kill_process_group, waitpid};
    use rustix::termios::tcsetpgrp;
    use std::os::unix::process::CommandExt;

    // Taking the terminal back from the background would stop a shell
    // that did not block SIGTTOU.
    let ttou = nix::sys::signal::SigSet::from(nix::sys::signal::Signal::SIGTTOU);
    nix::sys::signal::pthread_sigmask(nix::sys::signal::SigmaskHow::SIG_BLOCK, Some(&ttou), None)
        .unwrap();
    let report = open_report();
    #[expect(
        clippy::zombie_processes,
        reason = "reaped below with waitpid, which also reports stops"
    )]
    let job = Command::new(std::env::current_exe().unwrap())
        .env(
            CHILD,
            std::env::var(JOB_MODE).unwrap_or_else(|_| "session".to_owned()),
        )
        .env(CTTY, "inherit")
        .process_group(0)
        .spawn()
        .unwrap();
    let job = Pid::from_child(&job);
    append_report_line(&report, &format!("PID {}", job.as_raw_nonzero()));
    let stdin = std::io::stdin();
    tcsetpgrp(&stdin, job).unwrap();
    loop {
        let (_, status) = waitpid(Some(job), WaitOptions::UNTRACED).unwrap().unwrap();
        tcsetpgrp(&stdin, getpgrp()).unwrap();
        if let Some(signal) = status.stopping_signal() {
            append_report_line(&report, &format!("STOPPED {signal} {}", terminal_mode()));
            tcsetpgrp(&stdin, job).unwrap();
            kill_process_group(job, Signal::CONT).unwrap();
            continue;
        }
        append_report_line(&report, &format!("JOB {:?}", status.exit_status()));
        return;
    }
}

/// A new session whose controlling terminal is the prompt's own (`slave`),
/// another terminal (a path), or none; or the session of a job-control
/// shell (`inherit`).
fn take_controlling_terminal() {
    if std::env::var(CTTY).unwrap() == "inherit" {
        return;
    }
    rustix::process::setsid().unwrap();
    match std::env::var(CTTY).unwrap().as_str() {
        "none" => {}
        "slave" => rustix::process::ioctl_tiocsctty(std::io::stdin()).unwrap(),
        #[cfg(target_os = "macos")]
        "display" => rustix::process::ioctl_tiocsctty(std::io::stdout()).unwrap(),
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

// ── The runner ────────────────────────────────────────────────────────────

/// A test: its name and body, which fails by panicking.
type Test = (&'static str, fn());

macro_rules! test {
    ($name:ident) => {
        (stringify!($name), $name)
    };
}

/// Every test, in the order they are reported.
const TESTS: &[Test] = &[
    test!(late_start_fails_before_touching_the_terminal),
    test!(terminal_mode_check_detects_a_raw_terminal),
    test!(prompts_edit_lines_and_recall_history_on_every_terminal),
    test!(prompts_edit_on_the_standard_streams_not_the_controlling_terminal),
    test!(insertion_mid_line_and_recall_match_the_reference),
    test!(input_wrapping_past_the_margin_edits_in_place),
    test!(editing_keys_match_the_reference),
    test!(multibyte_input_edits_by_character),
    test!(prompts_are_styled_like_the_reference),
    test!(prompts_read_raw_input_as_soon_as_they_appear),
    test!(typed_ahead_answers_carry_across_prompts),
    test!(bracketed_paste_never_submits_before_enter),
    test!(color_settings_keep_paste_protection),
    test!(the_users_inputrc_is_not_read),
    test!(enter_after_a_whole_paste_submits),
    test!(a_paste_read_as_keys_never_answers),
    test!(pastes_on_terminals_without_escapes_are_typing),
    test!(ctrl_d_on_an_empty_line_leaves_every_prompt),
    test!(ctrl_d_queued_before_the_prompt_follows_the_kernel),
    test!(closing_the_terminal_ends_input),
    test!(interrupts_end_the_prompt_and_restore_the_terminal),
    test!(termination_signals_restore_the_terminal_and_end_the_process),
    test!(ctrl_z_stops_the_job_with_the_terminal_restored),
    test!(signals_inside_a_paste_wait_for_its_end),
    test!(a_stop_inside_a_paste_waits_for_its_end_and_forfeits_the_answer),
    test!(a_stop_after_a_finished_paste_keeps_the_edit),
    test!(stops_and_continues_inside_a_paste_follow_the_latest),
    test!(stops_and_continues_at_the_confirmation_with_sigcont_default),
    test!(stops_and_continues_at_the_confirmation_with_sigcont_caught),
    test!(stops_and_continues_at_the_confirmation_with_sigcont_blocked),
    test!(a_stop_the_program_blocks_stays_its_own),
    test!(stops_outside_prompts_take_effect_at_once),
    test!(the_prompt_ends_with_the_program),
    test!(the_program_restores_the_terminal_when_its_prompt_dies),
    test!(signals_act_on_the_prompt_through_the_program_alone),
    test!(paste_marking_is_turned_off_whatever_the_modes),
    test!(signal_masks_do_not_strand_the_prompt),
    #[cfg(target_os = "macos")]
    test!(controlling_terminal_aliases_keep_editing),
    #[cfg(target_os = "macos")]
    test!(shared_alias_hangup_is_end_of_input),
    #[cfg(target_os = "macos")]
    test!(shared_alias_hangup_after_input_timeout_is_eof),
    test!(losing_the_display_ends_the_prompt_without_an_answer),
    test!(losing_the_display_still_drains_an_open_paste),
    test!(session_state_survives_interrupts_and_end_of_input),
    test!(listing_width_follows_the_standard_streams),
    test!(resizing_during_input_keeps_the_screen_and_cursor_in_place),
    test!(the_line_follows_standard_outputs_window),
    test!(resizing_during_input_keeps_editing_correct),
];

/// Run the tests libtest-style: names (substrings, or whole with
/// `--exact`) select tests, `--skip NAME` drops them, `--list` lists them,
/// and `--test-threads=N` (or `RUST_TEST_THREADS`) sets how many run at
/// once. Other options are accepted and ignored.
fn run_tests() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut filters = Vec::new();
    let mut skips = Vec::new();
    let (mut exact, mut list, mut ignored) = (false, false, false);
    let mut threads = std::env::var("RUST_TEST_THREADS")
        .ok()
        .and_then(|n| n.parse().ok());
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--exact" => exact = true,
            "--list" => list = true,
            "--ignored" => ignored = true,
            "--skip" => skips.extend(rest.next()),
            "--test-threads" | "--color" | "--format" | "--logfile" | "-Z" => {
                rest.next();
            }
            _ => {
                if let Some(n) = arg.strip_prefix("--test-threads=") {
                    threads = n.parse().ok();
                } else if !arg.starts_with('-') {
                    filters.push(arg.as_str());
                }
            }
        }
    }
    let matches = |name: &str, pattern: &str| {
        if exact {
            name == pattern
        } else {
            name.contains(pattern)
        }
    };
    let selected: Vec<Test> = TESTS
        .iter()
        .copied()
        .filter(|&(name, _)| {
            !ignored
                && (filters.is_empty() || filters.iter().any(|f| matches(name, f)))
                && !skips.iter().any(|s| matches(name, s))
        })
        .collect();
    if list {
        for (name, _) in &selected {
            println!("{name}: test");
        }
        return ExitCode::SUCCESS;
    }
    let threads: usize = threads
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from))
        .max(1);
    println!("\nrunning {} tests", selected.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads.min(selected.len()) {
            scope.spawn(|| {
                while let Some(&(name, body)) = selected.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let passed = std::thread::Builder::new()
                        .name(name.to_owned())
                        .spawn(body)
                        .unwrap()
                        .join()
                        .is_ok();
                    println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
                    if !passed {
                        failed.lock().unwrap().push(name);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    if !failed.is_empty() {
        println!("\nfailures:");
        for name in &failed {
            println!("    {name}");
        }
    }
    println!(
        "\ntest result: {}. {} passed; {} failed; 0 ignored; 0 measured; {} filtered out\n",
        if failed.is_empty() { "ok" } else { "FAILED" },
        selected.len() - failed.len(),
        failed.len(),
        TESTS.len() - selected.len(),
    );
    if failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(101)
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
    /// Standard output on a terminal of its own, this many columns wide.
    output_columns: Option<u16>,
    /// The terminal's modes before the program starts.
    modes: Option<Termios>,
}

fn spec(mode: &'static str) -> Spec {
    Spec {
        mode,
        vars: vec![("TERM".to_owned(), "xterm".to_owned())],
        prequeued: String::new(),
        ctty: Ctty::Slave,
        asks: 1,
        inputrc: String::new(),
        output_columns: None,
        modes: None,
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

    fn modes(mut self, modes: Termios) -> Self {
        self.modes = Some(modes);
        self
    }

    fn output_columns(mut self, columns: u16) -> Self {
        self.output_columns = Some(columns);
        self
    }

    /// The child sees only these variables, a synthetic inputrc, and no
    /// home directory, never the developer's own settings, and starts with
    /// the default action for every signal the tests send.
    fn start(self) -> Session {
        default_dispositions();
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
        let output = self.output_columns.map(terminal);
        if let Some(modes) = &self.modes {
            rustix::termios::tcsetattr(&slave, rustix::termios::OptionalActions::Now, modes)
                .unwrap();
        }
        let initial = tcgetattr(&slave).unwrap();
        let mut writer = master;
        writer.write_all(self.prequeued.as_bytes()).unwrap();
        let stdout = match &output {
            Some((_, tty)) => tty.try_clone().unwrap(),
            None => slave.try_clone().unwrap(),
        };
        let child = Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(CHILD, self.mode)
            .env(REPORT, &report)
            .env(CTTY, ctty)
            .env(ASKS, self.asks.to_string())
            .env("INPUTRC", &inputrc)
            .envs(self.vars)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(slave.try_clone().unwrap()))
            .spawn()
            .unwrap();
        drop(guard);
        let output_master = output.map(|(master, _)| master);
        let shown = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reader = output_master
            .as_ref()
            .unwrap_or(&writer)
            .try_clone()
            .unwrap();
        let (sink, stopped) = (shown.clone(), stop.clone());
        std::thread::spawn(move || drain(reader, &sink, &stopped));
        Session {
            writer: Some(writer),
            output_master,
            slave,
            initial,
            output: shown,
            stop,
            child,
            report,
            other,
            _dir: dir,
        }
    }
}

/// Whoever started the tests may have ignored signals (a shell does for a
/// background job's SIGINT and SIGQUIT, `nohup` for SIGHUP), and children
/// inherit that; the program rightly keeps a signal it was told to ignore
/// ignored. Children inherit a caught signal as the default action, so
/// this process catches each signal the tests send and then takes its
/// default action itself.
fn default_dispositions() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for signal in [
            Signal::INT,
            Signal::QUIT,
            Signal::TERM,
            Signal::HUP,
            Signal::ALARM,
            Signal::TSTP,
        ] {
            let always = Arc::new(AtomicBool::new(true));
            signal_hook::flag::register_conditional_default(signal.as_raw(), always).unwrap();
        }
    });
}

fn window(columns: u16) -> rustix::termios::Winsize {
    rustix::termios::Winsize {
        ws_row: 24,
        ws_col: columns,
        ws_xpixel: 0,
        ws_ypixel: 0,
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
    /// Standard output's own terminal, when it has one.
    output_master: Option<File>,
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

    /// The job-control fixture's program.
    fn job(&self) -> Pid {
        let report = fs::read_to_string(&self.report).unwrap();
        let pid = report.lines().find_map(|l| l.strip_prefix("PID ")).unwrap();
        Pid::from_raw(pid.parse().unwrap()).unwrap()
    }

    fn signal(&self, signal: Signal) {
        kill_process(Pid::from_child(&self.child), signal).unwrap();
    }

    /// Resize standard output's terminal.
    fn resize(&self, columns: u16) {
        let master = self.output_master.as_ref().or(self.writer.as_ref());
        tcsetwinsize(master.unwrap(), window(columns)).unwrap();
    }

    /// Resize standard input's terminal alone.
    fn resize_input(&self, columns: u16) {
        tcsetwinsize(self.writer.as_ref().unwrap(), window(columns)).unwrap();
    }

    /// Close the terminal's master side, as when a terminal window closes.
    fn hang_up(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.writer = None;
    }

    /// Close standard output's own terminal; writing to it then fails.
    fn hang_up_output(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.output_master = None;
        // The output reader lets go of its copy within one poll tick.
        std::thread::sleep(Duration::from_millis(200));
    }

    /// The prompt's terminal is back in the modes it started with.
    fn restored(&self) -> bool {
        // macOS revokes the terminal's slave side once the session leader
        // exits; its master side reports the same, shared modes.
        let now = tcgetattr(&self.slave).or_else(|error| match &self.writer {
            Some(master) if cfg!(target_os = "macos") => tcgetattr(master),
            _ => Err(error),
        });
        // PENDIN is the kernel's own note to reprint queued input, not a
        // mode a program sets.
        let local = |termios: &Termios| termios.local_modes - LocalModes::PENDIN;
        now.is_ok_and(|now| {
            local(&now) == local(&self.initial)
                && now.input_modes == self.initial.input_modes
                && now.output_modes == self.initial.output_modes
        })
    }

    /// Wait until the report satisfies `done`.
    fn wait_for_report(&self, what: &str, done: impl Fn(&str) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let report = fs::read_to_string(&self.report).unwrap_or_default();
            if done(&report) {
                return;
            }
            assert!(Instant::now() < deadline, "no {what} in {report:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn finish(mut self) -> Finished {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!(
                    "child still running: {:?}\nreport: {:?}",
                    self.text(),
                    fs::read_to_string(&self.report).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let restored = self.restored();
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

fn late_start_fails_before_touching_the_terminal() {
    spec("late-start").start().finish().expect("REFUSED");
}

/// The restoration check sees a terminal left raw.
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

fn prompts_are_styled_like_the_reference() {
    const STYLED: &str = "\x1b[1mSelect releases to grab\x1b[0m\x1b[1;2m (1-5, ranges or 'all'; Enter or q exits): \x1b[0m";
    for (vars, styled, editor_escapes) in [
        (&[("TERM", "xterm")][..], true, true),
        (&[("TERM", "xterm"), ("NO_COLOR", "1")], true, true),
        (&[("FORCE_COLOR", "")], false, true),
        (&[("TTY_COMPATIBLE", "1"), ("FORCE_COLOR", "")], true, true),
        (&[("TERM", "xterm"), ("TTY_COMPATIBLE", "0")], false, false),
        (&[("TERM", "dumb")], false, false),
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
            assert!(finished.output.contains("Select releases to grab (1-5,"));
        }
        assert_eq!(
            finished.output.contains("\x1b[?2004h"),
            editor_escapes,
            "{vars:?}"
        );
        if !editor_escapes {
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
fn prompts_read_raw_input_as_soon_as_they_appear() {
    let mut session = spec("session").asks(2).start();
    session.answer(SELECT, 1, "1,3\x17\r");
    session.answer(SELECT, 2, &format!("2{LEFT}\x7f\r"));
    let finished = session.finish();
    finished.expect(r#"ANSWER 0 Some("1,") cooked"#);
    finished.expect(r#"ANSWER 1 Some("2") cooked"#);
}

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
/// a real Enter, even when the terminal's paste markers arrive in pieces.
fn bracketed_paste_never_submits_before_enter() {
    {
        for split in [false, true] {
            let mut session = spec("prompts").start();
            session.wait_for(SELECT, 1);
            // The terminal was asked to mark pastes.
            assert!(session.text().contains("\x1b[?2004h"));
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
        ("empty FORCE_COLOR", spec("grab").var("FORCE_COLOR", "")),
        (
            "NO_COLOR with empty FORCE_COLOR",
            spec("grab").vars(&[("NO_COLOR", "1"), ("FORCE_COLOR", "")]),
        ),
    ];
    for (what, spec) in cases {
        paste_selection_and_yes(spec, what);
    }
}

/// The user's inputrc is never read: its bindings, here a macro typing an
/// answer and paste protection turned off, change nothing.
fn the_users_inputrc_is_not_read() {
    let inputrc = "set enable-bracketed-paste off\n\"z\": \"1\\ry\\r\"\n";
    let mut session = spec("session").inputrc(inputrc).start();
    session.answer(SELECT, 1, "z\r");
    session.finish().expect(r#"ANSWER 0 Some("z") cooked"#);
    paste_selection_and_yes(spec("grab").inputrc(inputrc), "inputrc");
}

/// Enter typed after a whole paste submits it, as typing would.
fn enter_after_a_whole_paste_submits() {
    let mut session = spec("grab").start();
    session.answer(SELECT, 1, &format!("{PASTE_START}1{PASTE_END}\r"));
    session.answer(PROCEED, 1, &format!("{PASTE_START}y{PASTE_END}"));
    session.wait_until("the pasted y", |text| {
        text.rsplit_once("[n]o: ")
            .is_some_and(|(_, typed)| typed.contains('y'))
    });
    session.send("\r");
    session.finish().expect("POST [0]");
}

/// Readline treats a paste as typed keys when it arrives after Ctrl-V
/// (quoted insert), in vi command mode (Meta-Ctrl-J, then Escape), or after
/// a Ctrl-X or Escape prefix. A pasted newline then reaches Readline as
/// Enter, and in vi command mode would submit the `1` typed before it. The
/// prompt ends without an answer instead, but only once the rest of the
/// paste is read, so none of it reaches whatever reads the terminal next;
/// what was typed after the paste does. In an incremental search (Ctrl-R)
/// the paste becomes search text, and only the Enter typed after it
/// answers.
fn a_paste_read_as_keys_never_answers() {
    for (prefix, outcome, next) in [
        ("\x16", "EXIT Ok(None)", "\n"),
        ("\x1b\n\x1b", "EXIT Ok(None)", "\n"),
        ("\x18", "EXIT Ok(None)", "\n"),
        ("\x1b", "EXIT Ok(None)", "\n"),
        ("\x12", "CANCELLED Ok(Cancel)", "end\n"),
    ] {
        let mut session = spec("grab").var(THEN_READ, "1").start();
        session.answer(SELECT, 1, &format!("1{prefix}"));
        // Let Readline act on the prefix first.
        std::thread::sleep(Duration::from_millis(100));
        session.send(&format!("{PASTE_START}\ry\r{PASTE_END}"));
        if prefix == "\x12" {
            // Enter after the paste accepts the original selection. Only
            // the new confirmation prompt should receive the cancellation.
            session.send("\r");
            session.answer(PROCEED, 1, "q\r");
            session.wait_for_report("cancellation", |report| !report.is_empty());
            session.send("end\r");
        } else {
            // The paste itself must end the prompt. The next reader, not
            // Readline, gets the first Enter typed after that.
            session.wait_for_report("abandoned prompt", |report| !report.is_empty());
            session.send("\r");
        }
        let finished = session.finish();
        assert_eq!(
            finished.report,
            format!("{outcome}\nNEXT {next:?}\nDONE\n"),
            "{prefix:?}: {:?}",
            finished.output
        );
        assert!(finished.restored, "{prefix:?}");
    }
}

/// A terminal without escapes (`TERM=dumb`, or escapes turned off) cannot
/// be asked to mark pastes, and is sent no escape sequences at all. A paste
/// then reaches the program as the same bytes as typing ahead, so a pasted
/// selection and `y` answer both prompts, as typed answers do; the
/// reference behaves the same there.
fn pastes_on_terminals_without_escapes_are_typing() {
    for spec in [
        spec("grab").var("TERM", "dumb"),
        spec("grab").vars(&[("TERM", "unknown"), ("FORCE_COLOR", "")]),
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
/// every remaining prompt, also mid-paste; with one, the kernel's SIGHUP
/// ends the process unless the prompt has already seen end of input.
fn closing_the_terminal_ends_input() {
    for moment in [Moment::Typing, Moment::Pasting] {
        let mut session = spec("session").ctty(Ctty::None).asks(2).start();
        reach(&mut session, moment);
        session.hang_up();
        let finished = session.finish();
        assert!(
            finished.status.success(),
            "{moment:?}: {:?}",
            finished.status
        );
        assert!(
            finished.report.starts_with("ANSWER 0 None"),
            "{moment:?}: {:?}",
            finished.report
        );
        assert!(finished.report.ends_with("DONE\n"), "{:?}", finished.report);
    }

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

/// SIGINT from the keyboard or sent to the program interrupts the prompt,
/// which the caller sees as `Interrupted`; the terminal is restored and the
/// next prompt works. Inside a paste, the prompt first reads the paste to
/// its end, so the next prompt starts outside it.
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
            if matches!(moment, Moment::Pasting) {
                session.send(PASTE_END);
            }
            session.answer(SELECT, 2, "5\r");
            let finished = session.finish();
            finished.expect("ANSWER 0 Err(Interrupted) cooked");
            finished.expect(r#"ANSWER 1 Some("5") cooked"#);
        }
    }
}

/// SIGTERM, SIGHUP, SIGQUIT, and SIGALRM sent to the program at any point
/// restore the terminal and then end the program by the same signal (inside
/// a paste, once it has ended).
fn termination_signals_restore_the_terminal_and_end_the_process() {
    for signal in [Signal::TERM, Signal::HUP, Signal::QUIT, Signal::ALARM] {
        for moment in MOMENTS {
            let mut session = spec("session").start();
            reach(&mut session, moment);
            session.signal(signal);
            if matches!(moment, Moment::Pasting) {
                session.send(PASTE_END);
            }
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

/// Ctrl-Z, or SIGTSTP sent to the program alone, restores the terminal
/// before the job stops; continued, the prompt takes the terminal back,
/// redraws, and keeps the edit, every time.
fn ctrl_z_stops_the_job_with_the_terminal_restored() {
    let mut session = spec("job").start();
    reach(&mut session, Moment::Typing);
    for (stops, keyboard) in [(1, true), (2, false), (3, true)] {
        if keyboard {
            session.send("\x1a");
        } else {
            let report = fs::read_to_string(&session.report).unwrap();
            let pid = report.lines().find_map(|l| l.strip_prefix("PID ")).unwrap();
            kill_process(Pid::from_raw(pid.parse().unwrap()).unwrap(), Signal::TSTP).unwrap();
        }
        session.wait_for_report("a stop", |report| {
            report.matches("STOPPED").count() == stops
        });
        // Drawn again, with the edit, once continued.
        session.wait_for("12", stops + 1);
    }
    session.send("3\r");
    let finished = session.finish();
    let stopped = format!("STOPPED {} cooked", Signal::TSTP.as_raw());
    assert_eq!(
        finished.report.matches(&stopped).count(),
        3,
        "{:?}",
        finished.report
    );
    finished.expect(r#"ANSWER 0 Some("123") cooked"#);
    finished.expect("JOB Some(0)");
}

/// How a test delivers a signal.
#[derive(Debug, Clone, Copy)]
enum Delivery {
    /// The terminal's own key for it, which signals the whole job.
    Keyboard,
    /// Sent to the program's process alone.
    Program,
}

/// A paste that has begun is the prompt's until its end delimiter: an
/// interrupt, an ending signal, or Ctrl-Z that arrives meanwhile, from the
/// keyboard or sent to the program, waits for the paste to end, also while
/// the rest of a paste Readline already answered from is being discarded.
/// Then the caller gets the terminal with none of the paste in it, and
/// whatever was typed after the paste reaches the next reader.
fn signals_inside_a_paste_wait_for_its_end() {
    for prefix in ["", "\x16"] {
        for delivery in [Delivery::Keyboard, Delivery::Program] {
            let what = format!("{prefix:?} {delivery:?}");
            let mut session = spec("grab").var(THEN_READ, "1").start();
            session.wait_for(SELECT, 1);
            // With Ctrl-V first, Readline answers from the pasted newline
            // and the paste's rest is being discarded.
            session.send(&format!("{prefix}{PASTE_START}opaque-head\r"));
            pause();
            match delivery {
                Delivery::Keyboard => session.send("\x03"),
                Delivery::Program => session.signal(Signal::INT),
            }
            pause();
            let report = fs::read_to_string(&session.report).unwrap();
            assert!(report.is_empty(), "{what}: {report:?}");
            session.send(&format!("opaque-tail\r{PASTE_END}"));
            session.wait_for_report("an outcome", |report| !report.is_empty());
            session.send("after\r");
            let finished = session.finish();
            assert!(
                finished.report.starts_with("EXIT Err(") && finished.report.contains("Interrupted"),
                "{what}: {:?}",
                finished.report
            );
            assert!(
                finished.report.ends_with("NEXT \"after\\n\"\nDONE\n"),
                "{what}: {:?}",
                finished.report
            );
            assert!(finished.restored, "{what}");
        }
    }

    // An ending signal: the program ends by it, only after the paste.
    let mut session = spec("grab").start();
    session.wait_for(SELECT, 1);
    session.send(&format!("{PASTE_START}opaque-head\r"));
    pause();
    session.signal(Signal::TERM);
    pause();
    assert!(session.child.try_wait().unwrap().is_none());
    session.send(&format!("opaque-tail{PASTE_END}"));
    let finished = session.finish();
    assert_eq!(finished.status.signal(), Some(Signal::TERM.as_raw()));
    assert!(finished.restored);
    assert!(finished.report.is_empty(), "{:?}", finished.report);
}

/// Ctrl-Z inside a paste stops the job only once the paste has ended, and
/// the line that paste interrupted never becomes an answer: Enter then ends
/// the prompt without one. A stop after a paste has ended keeps the edit
/// (see `a_stop_after_a_finished_paste_keeps_the_edit`).
fn a_stop_inside_a_paste_waits_for_its_end_and_forfeits_the_answer() {
    for delivery in [Delivery::Keyboard, Delivery::Program] {
        let mut session = spec("job").start();
        session.wait_for(SELECT, 1);
        session.send(&format!("{PASTE_START}opaque\r"));
        pause();
        match delivery {
            Delivery::Keyboard => session.send("\x1a"),
            Delivery::Program => kill_process(session.job(), Signal::TSTP).unwrap(),
        }
        pause();
        let report = fs::read_to_string(&session.report).unwrap();
        assert!(!report.contains("STOPPED"), "{delivery:?}: {report:?}");
        session.send(PASTE_END);
        session.wait_for_report("a stop", |report| report.contains("STOPPED"));
        session.wait_for("opaque", 2);
        session.send("\r");
        let finished = session.finish();
        let stopped = format!("STOPPED {} cooked", Signal::TSTP.as_raw());
        finished.expect(&stopped);
        finished.expect("ANSWER 0 None cooked");
        finished.expect("JOB Some(0)");
    }
}

/// The control for the test above: a stop after a paste has ended, with the
/// pasted text erased and an answer typed instead, keeps that edit through
/// the stop, and Enter after continuing answers it, as with typing alone.
fn a_stop_after_a_finished_paste_keeps_the_edit() {
    for delivery in [Delivery::Keyboard, Delivery::Program] {
        let mut session = spec("job").start();
        session.wait_for(SELECT, 1);
        session.send(&format!("{PASTE_START}opaque{PASTE_END}"));
        session.wait_for("opaque", 1);
        // Ctrl-U erases the whole line.
        session.send("\x153");
        session.wait_for("3", 1);
        match delivery {
            Delivery::Keyboard => session.send("\x1a"),
            Delivery::Program => kill_process(session.job(), Signal::TSTP).unwrap(),
        }
        session.wait_for_report("a stop", |report| report.contains("STOPPED"));
        session.wait_for("3", 2);
        session.send("\r");
        let finished = session.finish();
        finished.expect(&format!("STOPPED {} cooked", Signal::TSTP.as_raw()));
        finished.expect(r#"ANSWER 0 Some("3") cooked"#);
        finished.expect("JOB Some(0)");
    }
}

/// Stops and continues sent while a paste holds a stop back count in
/// order, the latest winning: a continue after a stop withdraws it, so the
/// job never stops once it has been told to continue; a stop after a
/// continue stops it once, when the paste ends. A continue may be sent to
/// the program or its whole job. The same holds while the rest of a paste
/// Readline answered from is discarded, where the program stops the job
/// itself after the prompt.
fn stops_and_continues_inside_a_paste_follow_the_latest() {
    use rustix::process::kill_process_group;
    for prefix in ["", "\x16"] {
        for (order, group) in [
            ("S", false),
            ("SC", false),
            ("SC", true),
            ("CS", true),
            ("SCS", false),
        ] {
            let what = format!("{prefix:?} {order} group={group}");
            let mut session = spec("job").start();
            session.wait_for(SELECT, 1);
            session.send(&format!("{prefix}{PASTE_START}opaque\r"));
            pause();
            for step in order.chars() {
                match step {
                    'S' => kill_process(session.job(), Signal::TSTP).unwrap(),
                    _ if group => kill_process_group(session.job(), Signal::CONT).unwrap(),
                    _ => kill_process(session.job(), Signal::CONT).unwrap(),
                }
                pause();
            }
            let report = fs::read_to_string(&session.report).unwrap();
            assert!(!report.contains("STOPPED"), "{what}: {report:?}");
            session.send(&format!("tail{PASTE_END}"));
            let stops = usize::from(order.ends_with('S'));
            if stops == 1 {
                session.wait_for_report("a stop", |report| report.contains("STOPPED"));
            }
            if prefix.is_empty() {
                // The interrupted line, or the whole paste and then Enter.
                session.wait_for("tail", 1 + stops);
                session.send("\r");
            }
            let finished = session.finish();
            assert_eq!(
                finished.report.matches("STOPPED").count(),
                stops,
                "{what}: {:?}",
                finished.report
            );
            if stops == 1 {
                finished.expect(&format!("STOPPED {} cooked", Signal::TSTP.as_raw()));
            }
            let answer = if prefix.is_empty() && stops == 0 {
                r#"ANSWER 0 Some("opaque\ntail") cooked"#
            } else {
                "ANSWER 0 None cooked"
            };
            assert!(
                finished.report.lines().any(|line| line == answer),
                "{what}: {:?}",
                finished.report
            );
            finished.expect("JOB Some(0)");
        }
    }
}

/// What the program does with SIGCONT.
#[derive(Debug, Clone, Copy)]
enum Cont {
    Default,
    /// Its own handler.
    Caught,
    /// Blocked on every thread from the start.
    Blocked,
}

/// A stop held back by a paste is the kernel's: a continue after it
/// withdraws it whatever the program does with SIGCONT (its own handler
/// runs as usual, at once), and a stop after a continue stops the job
/// once, when the paste ends, in the foreground and with the terminal
/// restored. At the CLI's confirmation, a typed Edit afterwards reopens the
/// selection when nothing stopped; after a held stop the answer is
/// forfeited, so it cancels. With Ctrl-V first, Readline answers from the
/// pasted newline, the prompt ends without an answer once the paste has
/// ended, and the stop comes after the prompt. Nothing is ever grabbed,
/// and the line typed after the paste reaches the next reader.
fn stops_and_continues_at_the_confirmation(cont: Cont) {
    for prefix in ["", "\x16"] {
        for order in ["S", "SC", "CS", "SCS"] {
            let what = format!("{cont:?} {prefix:?} {order}");
            let mut spec = spec("job").var(JOB_MODE, "grab").var(THEN_READ, "1");
            spec = match cont {
                Cont::Default => spec,
                Cont::Caught => spec.var(CONT, "catch"),
                Cont::Blocked => spec.var(BLOCK_ALL, &Signal::CONT.as_raw().to_string()),
            };
            let mut session = spec.start();
            session.answer(SELECT, 1, "1\r");
            session.answer(PROCEED, 1, &format!("{prefix}{PASTE_START}opaque\r"));
            pause();
            for step in order.chars() {
                let signal = if step == 'S' {
                    Signal::TSTP
                } else {
                    Signal::CONT
                };
                kill_process(session.job(), signal).unwrap();
                pause();
            }
            let report = fs::read_to_string(&session.report).unwrap();
            assert!(!report.contains("STOPPED"), "{what}: {report:?}");
            let stops = usize::from(order.ends_with('S'));
            if prefix.is_empty() {
                session.send(&format!("tail{PASTE_END}"));
                if stops == 1 {
                    session.wait_for_report("a stop", |report| report.contains("STOPPED"));
                }
                // The pasted text, drawn again after a stop.
                session.wait_for("tail", 1 + stops);
                // Ctrl-U erases the line; then Edit, and quit the selection.
                session.send("\x15e\r");
                if stops == 0 {
                    session.answer(SELECT, 2, "q\r");
                }
                // Typed once the prompt is over: Linux keeps what raw mode
                // read as it was, without turning Return into a newline.
                session.wait_for_report("an outcome", |r| {
                    r.contains("EXIT") || r.contains("CANCELLED")
                });
                session.send("after\r");
            } else {
                // Queued with the paste's end; Ctrl-J ends the line in
                // either mode.
                session.send(&format!("tail{PASTE_END}after\n"));
            }
            let finished = session.finish();
            let report = &finished.report;
            assert_eq!(
                report.matches("STOPPED").count(),
                stops,
                "{what}: {report:?}"
            );
            if stops == 1 {
                finished.expect(&format!("STOPPED {} cooked", Signal::TSTP.as_raw()));
            }
            assert!(!report.contains("POST"), "{what}: {report:?}");
            let outcome = if prefix.is_empty() && stops == 0 {
                "EXIT Ok(None)"
            } else {
                "CANCELLED Ok(Cancel)"
            };
            finished.expect(outcome);
            finished.expect(r#"NEXT "after\n""#);
            if matches!(cont, Cont::Caught) {
                finished.expect("CONT CAUGHT");
            }
            finished.expect("JOB Some(0)");
        }
    }
}

fn stops_and_continues_at_the_confirmation_with_sigcont_default() {
    stops_and_continues_at_the_confirmation(Cont::Default);
}

fn stops_and_continues_at_the_confirmation_with_sigcont_caught() {
    stops_and_continues_at_the_confirmation(Cont::Caught);
}

fn stops_and_continues_at_the_confirmation_with_sigcont_blocked() {
    stops_and_continues_at_the_confirmation(Cont::Blocked);
}

/// A program that blocks SIGTSTP on every thread keeps its stops: no stop
/// sent during a prompt stops it then, and none is withdrawn or made up
/// for it. Its mask is intact when the program is done, and unblocking
/// SIGTSTP then stops the job, in the foreground with the terminal cooked,
/// exactly when the kernel still holds a stop: the latest of stops and
/// continues sent during the prompt was a stop.
fn a_stop_the_program_blocks_stays_its_own() {
    for order in ["S", "SC", "CS", "SCS", "C"] {
        let mut session = spec("job")
            .var(BLOCK_ALL, &Signal::TSTP.as_raw().to_string())
            .var(UNBLOCK_AFTER, "1")
            .start();
        session.wait_for(SELECT, 1);
        for step in order.chars() {
            let signal = if step == 'S' {
                Signal::TSTP
            } else {
                Signal::CONT
            };
            kill_process(session.job(), signal).unwrap();
            pause();
        }
        let report = fs::read_to_string(&session.report).unwrap();
        assert!(!report.contains("STOPPED"), "{order}: {report:?}");
        session.send("3\r");
        let finished = session.finish();
        finished.expect(r#"ANSWER 0 Some("3") cooked"#);
        finished.expect("JOB Some(0)");
        let (before, after) = finished.report.split_once("MASK kept\n").unwrap();
        assert!(
            !before.contains("STOPPED"),
            "{order}: {:?}",
            finished.report
        );
        let stops = usize::from(order.ends_with('S'));
        let stopped = format!("STOPPED {} cooked\nUNBLOCKED\n", Signal::TSTP.as_raw());
        let expected = if stops == 1 {
            stopped.as_str()
        } else {
            "UNBLOCKED\n"
        };
        assert!(
            after.starts_with(expected),
            "{order}: {:?}",
            finished.report
        );
    }
}

/// Outside a prompt, Ctrl-Z or SIGTSTP sent to the program stops it at
/// once, as it would any program, and it carries on once continued.
fn stops_outside_prompts_take_effect_at_once() {
    for delivery in [Delivery::Keyboard, Delivery::Program] {
        let mut session = spec("job")
            .var(JOB_MODE, "grab")
            .var(THEN_READ, "1")
            .start();
        session.answer(SELECT, 1, "q\r");
        session.wait_for_report("the selection's end", |report| report.contains("EXIT"));
        match delivery {
            Delivery::Keyboard => session.send("\x1a"),
            Delivery::Program => kill_process(session.job(), Signal::TSTP).unwrap(),
        }
        session.wait_for_report("a stop", |report| report.contains("STOPPED"));
        session.send("after\r");
        let finished = session.finish();
        finished.expect(&format!("STOPPED {} cooked", Signal::TSTP.as_raw()));
        finished.expect(r#"NEXT "after\n""#);
        finished.expect("JOB Some(0)");
    }
}

/// Time for the processes to act on what was just sent, so that a prompt
/// that would act too early is seen doing so. What the tests then expect
/// does not depend on it.
fn pause() {
    std::thread::sleep(Duration::from_millis(300));
}

/// When the program dies without a chance to clean up, its prompt notices,
/// restores the terminal, and exits without answering.
fn the_prompt_ends_with_the_program() {
    for moment in MOMENTS {
        let mut session = spec("session").ctty(Ctty::None).start();
        reach(&mut session, moment);
        session.signal(Signal::KILL);
        let deadline = Instant::now() + DEADLINE;
        while !session.restored() {
            assert!(
                Instant::now() < deadline,
                "{moment:?}: {:?}",
                session.text()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let finished = session.finish();
        assert_eq!(finished.status.signal(), Some(Signal::KILL.as_raw()));
        assert!(finished.report.is_empty(), "{:?}", finished.report);
    }
}

/// When the prompt's own process dies without restoring the terminal, the
/// program puts the terminal's modes back and turns paste marking off, with
/// or without a controlling terminal, and the prompt has no answer.
fn the_program_restores_the_terminal_when_its_prompt_dies() {
    for ctty in [Ctty::Slave, Ctty::None] {
        let mut session = spec("session").ctty(ctty).start();
        reach(&mut session, Moment::Typing);
        let prompts = children(Pid::from_child(&session.child));
        assert_eq!(prompts.len(), 1, "{ctty:?}");
        kill_process(prompts[0], Signal::KILL).unwrap();
        let finished = session.finish();
        finished.expect("ANSWER 0 Err(Other) cooked");
        let (_, after) = finished.output.rsplit_once("\x1b[?2004h").unwrap();
        assert!(after.contains("\x1b[?2004l"), "{ctty:?}: {after:?}");
    }
}

/// The program alone decides what a signal does to its prompt: a signal
/// from the keyboard reaches both processes, and acts once, through the
/// program. Sent to the prompt's own process, it changes nothing.
fn signals_act_on_the_prompt_through_the_program_alone() {
    let mut session = spec("session").start();
    reach(&mut session, Moment::Typing);
    let prompts = children(Pid::from_child(&session.child));
    assert_eq!(prompts.len(), 1);
    for signal in [
        Signal::INT,
        Signal::QUIT,
        Signal::TERM,
        Signal::HUP,
        Signal::ALARM,
        Signal::TSTP,
    ] {
        kill_process(prompts[0], signal).unwrap();
    }
    session.send("\r");
    session.finish().expect(r#"ANSWER 0 Some("12") cooked"#);
}

/// Paste marking is the terminal emulator's setting, not the terminal
/// driver's: when the prompt's process dies while the driver's modes are
/// as the program found them (a terminal already in Readline's modes),
/// the program still turns paste marking off.
fn paste_marking_is_turned_off_whatever_the_modes() {
    let mut session = spec("session").start();
    reach(&mut session, Moment::Typing);
    let readline = tcgetattr(&session.slave).unwrap();
    session.send("\r");
    session.finish().expect(r#"ANSWER 0 Some("12") cooked"#);

    // Readline's modes turn echo off, so with them in place it echoes
    // nothing typed; the prompt is all there is to see.
    let mut session = spec("session").modes(readline).start();
    reach(&mut session, Moment::Idle);
    assert!(session.restored(), "the prompt changed the modes");
    let prompts = children(Pid::from_child(&session.child));
    assert_eq!(prompts.len(), 1);
    kill_process(prompts[0], Signal::KILL).unwrap();
    let finished = session.finish();
    assert!(finished.restored);
    assert!(
        finished.report.starts_with("ANSWER 0 Err(Other) raw\n"),
        "{:?}",
        finished.report
    );
    let (_, after) = finished.output.rsplit_once("\x1b[?2004h").unwrap();
    assert!(after.contains("\x1b[?2004l"), "{after:?}");
}

/// The processes whose parent is `parent`.
fn children(parent: Pid) -> Vec<Pid> {
    let listing = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .output()
        .unwrap();
    String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(|n| n.parse::<i32>().ok());
            let (pid, ppid) = (fields.next()??, fields.next()??);
            (ppid == parent.as_raw_nonzero().get()).then(|| Pid::from_raw(pid))?
        })
        .collect()
}

/// A signal mask is the program's own business. SIGTERM blocked on the
/// thread that prompts, and taken by another thread, still ends the prompt
/// and then the program, with the terminal restored. With SIGCHLD blocked
/// everywhere, answers still arrive.
fn signal_masks_do_not_strand_the_prompt() {
    let term = Signal::TERM.as_raw().to_string();
    let mut session = spec("session").var(BLOCK_PROMPT, &term).start();
    reach(&mut session, Moment::Typing);
    session.signal(Signal::TERM);
    let finished = session.finish();
    assert_eq!(finished.status.signal(), Some(Signal::TERM.as_raw()));
    assert!(finished.restored);
    assert!(finished.report.is_empty(), "{:?}", finished.report);

    let chld = Signal::CHILD.as_raw().to_string();
    let mut session = spec("session").var(BLOCK_ALL, &chld).start();
    session.answer(SELECT, 1, "4\r");
    session.finish().expect(r#"ANSWER 0 Some("4") cooked"#);
}

/// macOS reports POLLNVAL on a live `/dev/tty`, unlike its PTY slave.
/// Neither stream using the alias should end the prompt or block signals.
#[cfg(target_os = "macos")]
fn controlling_terminal_aliases_keep_editing() {
    for streams in ["in", "out", "in+out"] {
        let mut session = spec("session").var(TTY_ALIAS, streams).asks(3).start();
        session.answer(SELECT, 1, &format!("{PASTE_START}12{PASTE_END}{LEFT}3\r"));
        session.answer(SELECT, 2, "\x04");
        session.wait_for(SELECT, 3);
        session.signal(Signal::INT);
        let finished = session.finish();
        finished.expect(r#"ANSWER 0 Some("132") cooked"#);
        finished.expect("ANSWER 1 None cooked");
        finished.expect("ANSWER 2 Err(Interrupted) cooked");
    }

    // Either stream can be the alias when the display is separate. Block
    // SIGHUP so even a controlling display must be noticed by the child.
    for (alias, controlling) in [("in", "slave"), ("out", "display")] {
        for moment in [Moment::Idle, Moment::Pasting] {
            let mut session = spec("session")
                .var(TTY_ALIAS, alias)
                .var(CTTY, controlling)
                .var(BLOCK_ALL, &Signal::HUP.as_raw().to_string())
                .output_columns(100)
                .start();
            reach(&mut session, moment);
            session.hang_up_output();
            if matches!(moment, Moment::Pasting) {
                pause();
                assert!(!session.restored());
                // A real Enter queued behind the paste must not submit
                // the otherwise valid selection after display loss.
                session.send(&format!("{PASTE_END}\r"));
            }
            session.finish().expect("ANSWER 0 Err(Other) cooked");
        }
    }
}

/// The input alias reports EOF as readability. On a shared hangup that
/// still takes precedence over the simultaneous display failure.
#[cfg(target_os = "macos")]
fn shared_alias_hangup_is_end_of_input() {
    for streams in ["in", "in+out", "out"] {
        for moment in MOMENTS {
            let mut session = spec("session")
                .var(TTY_ALIAS, streams)
                .var(BLOCK_ALL, &Signal::HUP.as_raw().to_string())
                .start();
            reach(&mut session, moment);
            session.hang_up();
            let finished = session.finish();
            assert!(finished.status.success(), "{:?}", finished.status);
            assert!(
                finished.report.starts_with("ANSWER 0 None "),
                "{streams} {moment:?}: {:?}",
                finished.report
            );
        }
    }
}

/// A hangup can arrive after the input wait timed out but before the
/// display check. Hold the fixture and its editor across that interval.
#[cfg(target_os = "macos")]
fn shared_alias_hangup_after_input_timeout_is_eof() {
    use rustix::process::kill_process_group;

    for streams in ["in", "out", "in+out"] {
        let mut session = spec("session")
            .var(TTY_ALIAS, streams)
            .var(BLOCK_ALL, &Signal::HUP.as_raw().to_string())
            .start();
        session.wait_for(SELECT, 1);
        // The fixture called setsid before starting Readline.
        let group = Pid::from_child(&session.child);
        kill_process_group(group, Signal::STOP).unwrap();
        pause(); // Longer than the editor's 250 ms idle wait.
        session.hang_up();
        pause(); // Let the output reader drop its copy of the master.
        kill_process_group(group, Signal::CONT).unwrap();
        let finished = session.finish();
        assert!(finished.status.success(), "{:?}", finished.status);
        assert!(
            finished.report.starts_with("ANSWER 0 None "),
            "{streams}: {:?}",
            finished.report
        );
    }
}

/// With input still connected, losing just the display restores the
/// terminal and withholds the answer without waiting for another key.
fn losing_the_display_ends_the_prompt_without_an_answer() {
    for moment in [Moment::Idle, Moment::Typing] {
        let mut session = spec("session").output_columns(100).start();
        if matches!(moment, Moment::Typing) {
            // Unread keys on the display are not input for the prompt,
            // and must not mask a later hangup on macOS.
            let display = session.output_master.as_mut().unwrap();
            display.write_all(b"unread\n").unwrap();
        }
        reach(&mut session, moment);
        session.hang_up_output();
        session.finish().expect("ANSWER 0 Err(Other) cooked");
    }
}

/// Even after display loss, only keys following the paste reach the next
/// reader, including when Readline already took a pasted newline as Enter.
fn losing_the_display_still_drains_an_open_paste() {
    for prefix in ["", "\x16"] {
        // Only the display has a reader. Don't make stdin controlling:
        // macOS waits on exit for the next reader's echo to drain there.
        let mut session = spec("grab")
            .ctty(Ctty::None)
            .var(THEN_READ, "1")
            .output_columns(100)
            .start();
        session.answer(SELECT, 1, &format!("{prefix}{PASTE_START}1\r"));
        pause();
        session.hang_up_output();
        assert!(!session.restored());
        session.send(&format!("tail\r{PASTE_END}after\n"));
        let finished = session.finish();
        finished.expect(r#"NEXT "after\n""#);
        assert!(
            finished.report.starts_with("EXIT Err("),
            "{:?}",
            finished.report
        );
    }
}

// ── Session state ─────────────────────────────────────────────────────────

/// History and terminal modes survive interrupted and ended prompts: an
/// interrupted line is not remembered, repeats are stored once.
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

/// The screen for `output` on a terminal `columns` wide that changes width
/// at each `(offset, columns)` in `changes`.
fn screen_resized(output: &[u8], columns: u16, changes: &[(usize, u16)]) -> vt100::Screen {
    let size = |n: u16| NonZeroU16::new(n).unwrap();
    let mut parser = vt100::Parser::new(size(24), size(columns), 0);
    let mut done = 0;
    for &(offset, columns) in changes {
        parser.process(&output[done..offset]);
        parser.set_size(size(24), size(columns));
        done = offset;
    }
    parser.process(&output[done..]);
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

const PROMPT: &str = "Select releases to grab (1-5, ranges or 'all'; Enter or q exits): ";

/// `text` in rows of `columns` characters.
fn wrap(text: &str, columns: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(columns)
        .map(|row| row.iter().collect())
        .collect()
}

/// Wait until the output, on a terminal `columns` wide that changed width
/// at `changes`, shows the prompt as `rows` with the cursor at `cursor`;
/// returns the output's length then.
fn settle(
    session: &Session,
    columns: u16,
    changes: &[(usize, u16)],
    rows: &[String],
    cursor: (u16, u16),
) -> usize {
    let width = changes.last().map_or(columns, |&(_, columns)| columns);
    let deadline = Instant::now() + DEADLINE;
    loop {
        let bytes = session.output.lock().unwrap().clone();
        let shown = prompt_rows(&screen_resized(&bytes, columns, changes), width);
        if shown.0 == rows && shown.1 == cursor {
            return bytes.len();
        }
        assert!(
            Instant::now() < deadline,
            "{shown:?}, not {rows:?} {cursor:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A terminal emulator shows the prompt and answer in place, with the
/// cursor where typing goes, after the window narrows mid-answer and the
/// answer is edited.
fn resizing_during_input_keeps_the_screen_and_cursor_in_place() {
    let typed: String = "1234567890".repeat(8) + "abcde";
    assert_eq!((PROMPT.len(), typed.len()), (66, 85));

    let mut session = spec("session").start();
    session.wait_for(SELECT, 1);
    session.send(&typed);
    let line = format!("{PROMPT}{typed}");
    let before = settle(&session, 100, &[], &wrap(&line, 100), (1, 51));

    session.resize(48);
    settle(&session, 100, &[(before, 48)], &wrap(&line, 48), (3, 7));

    session.send(&format!("{}x", LEFT.repeat(9)));
    let edited = format!("{PROMPT}{}x{}", &typed[..76], &typed[76..]);
    settle(&session, 100, &[(before, 48)], &wrap(&edited, 48), (2, 47));

    session.send("\r");
    let answer = format!("{}x{}", &typed[..76], &typed[76..]);
    session
        .finish()
        .expect(&format!("ANSWER 0 Some({answer:?}) cooked"));
}

/// With standard output on a terminal of its own, the line is laid out for
/// that terminal's width, through every resize of it, down to one column
/// at a time, and resizing standard input's terminal changes nothing.
/// Resizing a terminal signals only the jobs it controls, so the prompt
/// notices the output's new size at the next key (here Ctrl-E, which moves
/// nowhere at the end of the line).
fn the_line_follows_standard_outputs_window() {
    let typed: String = "1234567890".repeat(8) + "abcde";
    let line = format!("{PROMPT}{typed}");
    let cursor = |columns: u16| {
        let length = u16::try_from(line.len()).unwrap();
        (length / columns, length % columns)
    };
    let mut session = spec("session").output_columns(48).start();
    session.wait_for(SELECT, 1);
    session.send(&typed);
    let mut changes = Vec::new();
    let mut shown = settle(&session, 48, &changes, &wrap(&line, 48), cursor(48));
    for columns in [30, 31, 30, 29] {
        session.resize(columns);
        session.send("\x05");
        changes.push((shown, columns));
        shown = settle(
            &session,
            48,
            &changes,
            &wrap(&line, columns.into()),
            cursor(columns),
        );
    }
    session.resize_input(20);
    session.send(LEFT);
    let left = |(row, column): (u16, u16)| {
        if column == 0 {
            (row - 1, 28)
        } else {
            (row, column - 1)
        }
    };
    settle(&session, 48, &changes, &wrap(&line, 29), left(cursor(29)));
    session.send("\r");
    session
        .finish()
        .expect(&format!("ANSWER 0 Some({typed:?}) cooked"));
}

/// Resizing mid-line, including to zero columns or with `COLUMNS=0`, keeps
/// editing correct.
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
