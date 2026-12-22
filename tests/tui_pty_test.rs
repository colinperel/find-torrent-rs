//! Product witnesses for the fullscreen binary, not a TestBackend harness.
//! An optional TROVA_TUI_PTY_BIN selects a separately built binary.
#![cfg(all(unix, feature = "readline"))]

#[path = "support/server.rs"]
mod server;

use axum::{
    Json, Router, body::Bytes, extract::RawQuery, http::StatusCode, response::IntoResponse,
    routing::get,
};
use nix::pty::{Winsize, openpty};
use nix::sys::termios::{
    LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcgetattr, tcsetattr,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::sync::{Notify, oneshot};

const ROWS: NonZeroU16 = NonZeroU16::new(36).unwrap();
const COLS: NonZeroU16 = NonZeroU16::new(120).unwrap();
const DEADLINE: Duration = Duration::from_secs(5);
// Cold Unicode regex compilation can exceed 5s under debug test load.
const COLD_RESULT_DEADLINE: Duration = Duration::from_secs(20);
const TICK: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};
const NO_WAIT: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 0,
};
const LEAVE_ALT: &str = "\x1b[?1049l";
/// Normal pointer tracking in SGR form.
const POINTER_ON: &str = "\x1b[?1000h\x1b[?1006h";
const CHILD_BIN: &str = "TROVA_PTY_CHILD_BIN";
const CHILD_QUERY: &str = "TROVA_PTY_CHILD_QUERY";
const TITLE: &str = "Witness.Film.2024.1080p.WEB-DL";
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const GUID: &str = "witness-target";
static SPAWN: Mutex<()> = Mutex::new(());

// Detach from the runner's controlling terminal without unsafe pre_exec.
// stdin/stdout are the witness PTY; crossterm falls back to it for sizing.
#[test]
#[ignore = "exec trampoline for the PTY witnesses"]
fn pty_child() {
    let Some(binary) = std::env::var_os(CHILD_BIN) else {
        return;
    };
    rustix::process::setsid().unwrap();
    let mut command = Command::new(binary);
    command
        .arg("--tui")
        .env_remove(CHILD_BIN)
        .env_remove(CHILD_QUERY);
    if let Some(query) = std::env::var_os(CHILD_QUERY) {
        command.arg(query);
    }
    panic!("exec trova: {}", command.exec());
}

struct Pty {
    child: Child,
    root: TempDir,
    master: File,
    slave: File,
    initial: Termios,
    parser: vt100::Parser,
    output: Vec<u8>,
}

impl Pty {
    fn start(url: &str, query: Option<&str>) -> Self {
        Self::start_with_config(url, query, "airdates = false\nhistory = false\n")
    }

    fn start_with_config(url: &str, query: Option<&str>, toml: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        fs::create_dir_all(config.join("trova")).unwrap();
        fs::write(config.join("trova/config.toml"), toml).unwrap();
        let media = root.path().join("media");
        let movies = media.join("Movies");
        let tv = media.join("TV Shows");
        fs::create_dir_all(&movies).unwrap();
        fs::create_dir_all(&tv).unwrap();
        let binary = std::env::var_os("TROVA_TUI_PTY_BIN")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_trova").into());
        let binary = std::path::absolute(binary).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .current_dir(root.path())
            .env("HOME", root.path())
            .env("XDG_CONFIG_HOME", config)
            .env("XDG_STATE_HOME", root.path().join("state"))
            .env("XDG_CACHE_HOME", root.path().join("cache"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("TROVA_MOVIES_DIR", movies)
            .env("TROVA_TV_DIR", tv)
            .env("TROVA_TVMAZE_URL", url)
            .env("PROWLARR_URL", url)
            .env("PROWLARR_API_KEY", "fixture-key")
            .env("TERM", "xterm-256color")
            .env("NO_COLOR", "1")
            .env("SSH_CONNECTION", "fixture-session")
            .env(CHILD_BIN, binary)
            .args(["--exact", "pty_child", "--ignored", "--quiet"]);
        if let Some(query) = query {
            command.env(CHILD_QUERY, query);
        }
        let _spawn = SPAWN.lock().unwrap();
        let size = Winsize {
            ws_row: ROWS.get(),
            ws_col: COLS.get(),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pair = openpty(Some(&size), None).unwrap();
        for fd in [&pair.master, &pair.slave] {
            fcntl_setfd(fd, FdFlags::CLOEXEC).unwrap();
        }
        let slave = File::from(pair.slave);
        let mut initial = tcgetattr(&slave).unwrap();
        // A non-default erase byte must survive the session as well as the flags.
        let erase = &mut initial.control_chars[SpecialCharacterIndices::VERASE as usize];
        *erase = if *erase == 0x08 { 0x7f } else { 0x08 };
        tcsetattr(&slave, SetArg::TCSANOW, &initial).unwrap();
        let initial = tcgetattr(&slave).unwrap();
        let child = command
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(File::create(root.path().join("stderr")).unwrap())
            .spawn()
            .unwrap();
        Self {
            child,
            root,
            master: pair.master.into(),
            slave,
            initial,
            parser: vt100::Parser::new(ROWS, COLS, 0),
            output: Vec::new(),
        }
    }

    fn send(&mut self, keys: &str) {
        self.master.write_all(keys.as_bytes()).unwrap();
    }

    /// Ensure the entire write precedes any read by the application.
    fn queue_while_stopped(&mut self, keys: &[u8]) {
        use rustix::process::{WaitOptions, waitpid};

        let pid = Pid::from_child(&self.child);
        kill_process(pid, Signal::STOP).unwrap();
        self.wait_for(Instant::now() + DEADLINE, "SIGSTOP", |_| {
            waitpid(Some(pid), WaitOptions::UNTRACED | WaitOptions::NOHANG)
                .unwrap()
                .is_some_and(|(_, status)| status.stopping_signal() == Some(Signal::STOP.as_raw()))
        });
        // Fail rather than block if the PTY cannot take the whole write.
        rustix::io::ioctl_fionbio(&self.master, true).unwrap();
        assert_eq!(self.master.write(keys).unwrap(), keys.len());
        rustix::io::ioctl_fionbio(&self.master, false).unwrap();
        kill_process(pid, Signal::CONT).unwrap();
    }

    /// Button text can reach the PTY before Ratatui finishes flushing the
    /// frame. Seeing Tab move focus proves that paint has returned before
    /// we send the affirmative key.
    fn confirm_review(&mut self) {
        self.send("\t");
        self.until_by(Instant::now() + DEADLINE, "Grab focused", |screen| {
            screen.rows(0, COLS.get()).enumerate().any(|(row, line)| {
                line.to_lowercase().contains("y grab 1")
                    && (0..COLS.get()).any(|col| {
                        let cell = screen.cell(row as u16, col).unwrap();
                        cell.contents() == "y" && cell.inverse()
                    })
            })
        });
        self.send("y");
    }

    fn press_escape(&mut self) {
        // A capable terminal sends unambiguous Escape only while flag 1 is set.
        assert!(self.parser.screen().alternate_screen());
        let output = String::from_utf8_lossy(&self.output);
        let (_, session) = output
            .rsplit_once("\x1b[?1049h")
            .expect("missing alternate screen entry");
        let (_, flags) = session
            .rsplit_once("\x1b[>")
            .expect("missing keyboard flags push");
        assert!(
            flags.starts_with("1u") && !flags.contains("\x1b[<") && !flags.contains("\x1b[="),
            "keyboard flag 1 is not in force"
        );
        self.send("\x1b[27u");
    }

    fn pump(&mut self, timeout: &Timespec) -> bool {
        let mut fds = [PollFd::new(&self.master, PollFlags::IN)];
        match poll(&mut fds, Some(timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => return false,
            Ok(_) => assert!(fds[0].revents().contains(PollFlags::IN)),
            Err(err) => panic!("PTY poll: {err}"),
        }
        let mut buf = [0; 8192];
        let n = self.master.read(&mut buf).unwrap();
        assert!(
            n != 0 && self.output.len() + n < 512 * 1024,
            "PTY output limit or EOF"
        );
        self.parser.process(&buf[..n]);
        self.output.extend_from_slice(&buf[..n]);
        true
    }

    fn until(&mut self, state: &str, ready: impl Fn(&str) -> bool) {
        self.until_by(Instant::now() + DEADLINE, state, |screen| {
            ready(&screen.contents().to_lowercase())
        });
    }

    fn until_by(&mut self, deadline: Instant, state: &str, ready: impl Fn(&vt100::Screen) -> bool) {
        self.wait_for(deadline, state, |pty| {
            let screen = pty.parser.screen();
            screen.alternate_screen() && ready(screen)
        });
    }

    fn wait_for(&mut self, deadline: Instant, state: &str, ready: impl Fn(&Self) -> bool) {
        loop {
            if ready(self) {
                return;
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                while self.pump(&NO_WAIT) {}
                panic!(
                    "child exited {status} waiting for {state}: {}",
                    self.diagnostic()
                );
            }
            assert!(
                Instant::now() < deadline,
                "waiting for {state}: {}",
                self.diagnostic()
            );
            self.pump(&TICK);
        }
    }

    fn diagnostic(&self) -> String {
        format!(
            "screen:\n{}\nstderr:\n{}",
            self.parser.screen().contents(),
            fs::read_to_string(self.root.path().join("stderr")).unwrap_or_default()
        )
    }

    fn assert_terminal_owned(&self) {
        let cooked = LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG;
        assert!(self.initial.local_flags.contains(cooked));
        assert!(
            !tcgetattr(&self.slave)
                .unwrap()
                .local_flags
                .intersects(cooked)
        );
        assert!(self.parser.screen().alternate_screen());
        assert!(self.parser.screen().bracketed_paste());
        assert_eq!(
            self.parser.screen().mouse_protocol_mode(),
            vt100::MouseProtocolMode::PressRelease
        );
        assert_eq!(
            self.parser.screen().mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Sgr
        );
    }

    fn interrupt(&self) -> usize {
        // pty_child execs the application, so the child PID is the actual app.
        kill_process(Pid::from_child(&self.child), Signal::INT).unwrap();
        self.output.len()
    }

    fn terminal_restored(&self) -> bool {
        let screen = self.parser.screen();
        !screen.alternate_screen()
            && !screen.bracketed_paste()
            && !screen.hide_cursor()
            && screen.mouse_protocol_mode() == vt100::MouseProtocolMode::None
            && screen.mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Default
            && tcgetattr(&self.slave).unwrap() == self.initial
    }

    fn interrupt_report(&self, signal_at: usize) -> String {
        assert!(
            self.terminal_restored(),
            "signal did not restore terminal modes"
        );
        let output = String::from_utf8_lossy(&self.output[signal_at..]);
        assert!(
            !output.contains("Quit? — grab in flight"),
            "unexpected quit guard"
        );
        assert!(!self.output.windows(5).any(|bytes| bytes == b"\x1b]52;"));
        let end = [LEAVE_ALT, "\x1b[?2004l", "\x1b[?25h"]
            .map(|mode| {
                output
                    .rfind(mode)
                    .expect("missing terminal teardown after signal")
                    + mode.len()
            })
            .into_iter()
            .max()
            .unwrap();
        let report = output[end..].trim();
        assert!(
            !report.contains('\x1b'),
            "report must be plain text: {report:?}"
        );
        report.to_owned()
    }

    fn wait_for_exit(&mut self, action: &str) -> ExitStatus {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "{action} did not exit: {}",
                self.diagnostic()
            );
            self.pump(&TICK);
        };
        while self.pump(&NO_WAIT) {}
        status
    }

    fn quit(mut self) -> String {
        self.send("q");
        let status = self.wait_for_exit("quit");
        assert!(status.success(), "exit {status}: {}", self.diagnostic());
        assert!(self.terminal_restored(), "{}", self.diagnostic());
        let output = String::from_utf8_lossy(&self.output);
        assert!(!output.contains("\x1b]52;"), "unexpected clipboard escape");
        output
            .rsplit_once(LEAVE_ALT)
            .expect("missing alternate-screen teardown")
            .1
            .to_lowercase()
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct Requests {
    searches: Mutex<Vec<String>>,
    grabs: Mutex<Vec<Bytes>>,
    fail: Notify,
    grab_received: Notify,
    /// While set, the next indexer listing waits for it to fire.
    held_listing: Mutex<Option<oneshot::Receiver<()>>>,
    listing_held: AtomicBool,
}

async fn fixture() -> (server::Server, Arc<Requests>) {
    fixture_with_held_grab(None).await
}

async fn fixture_with_held_grab(
    held: Option<(oneshot::Receiver<()>, StatusCode)>,
) -> (server::Server, Arc<Requests>) {
    let requests = Arc::new(Requests::default());
    let searches = requests.clone();
    let grabs = requests.clone();
    let listings = requests.clone();
    let held = Arc::new(Mutex::new(held));
    let router = Router::new()
        .route(
            "/api/v1/indexer",
            get(move || {
                let listings = listings.clone();
                async move {
                    let held = listings.held_listing.lock().unwrap().take();
                    if let Some(release) = held {
                        listings.listing_held.store(true, Ordering::SeqCst);
                        let _ = release.await;
                    }
                    Json(json!([{"id": 1, "name": "Witness", "enable": true}]))
                }
            }),
        )
        .route(
            "/api/v1/search",
            get(move |RawQuery(query): RawQuery| async move {
                let query = url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes())
                    .find_map(|(key, value)| (key == "query").then(|| value.into_owned()))
                    .unwrap_or_default();
                let n = {
                    let mut recorded = searches.searches.lock().unwrap();
                    recorded.push(query.clone());
                    recorded.len()
                };
                match (query.as_str(), n) {
                    ("failure", 1) => {
                        searches.fail.notified().await;
                        StatusCode::BAD_GATEWAY.into_response()
                    }
                    ("failure", _) => std::future::pending().await,
                    ("big", _) => Json(
                        (0..60)
                            .map(|i| {
                                json!({
                                    "title": format!("Browse.Film.{i:03}.1080p.WEB-DL.x265.AAC"),
                                    "indexer": "Witness", "indexerId": 1, "protocol": "torrent",
                                    "guid": format!("big-{i}"), "seeders": 2000 + i * 13,
                                    "size": 2_000_000_000_u64,
                                })
                            })
                            .collect::<Vec<_>>(),
                    )
                    .into_response(),
                    ("partial", _) => Json(json!([{
                        "title": TITLE, "indexer": "Witness", "indexerId": 1,
                        "guid": GUID, "protocol": "torrent", "seeders": 42,
                    }, null]))
                    .into_response(),
                    ("success" | "replacement", _) => Json(json!([{
                        "title": TITLE, "indexer": "Witness", "indexerId": 1,
                        "guid": GUID, "protocol": "torrent", "seeders": 42,
                        "size": 3221225472_u64, "infoHash": HASH,
                        "magnetUrl": format!("magnet:?xt=urn:btih:{HASH}"),
                    }]))
                    .into_response(),
                    _ => StatusCode::BAD_REQUEST.into_response(),
                }
            })
            .post(move |body: Bytes| {
                let grabs = grabs.clone();
                let held = held.clone();
                async move {
                    grabs.grabs.lock().unwrap().push(body);
                    let response = held.lock().unwrap().take();
                    grabs.grab_received.notify_one();
                    if let Some((release, status)) = response {
                        // Dropping the sender on a test panic also frees the handler.
                        if release.await.is_err() {
                            return StatusCode::SERVICE_UNAVAILABLE;
                        }
                        return status;
                    }
                    StatusCode::NO_CONTENT
                }
            }),
        );
    (server::Server::start(router).await, requests)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn splash_search_failure_and_quit_without_waiting_for_retry() {
    let (server, requests) = fixture().await;
    let mut tui = Pty::start(&server.url, None);
    tui.until("idle splash", |screen| screen.contains("prowlarr ok"));
    tui.assert_terminal_owned();
    assert!(requests.searches.lock().unwrap().is_empty());
    tui.send("failure\r");
    tui.until("search in progress", |screen| screen.contains("searching"));
    requests.fail.notify_one();
    tui.until("failed search", |screen| {
        screen.contains("search failed") && screen.contains("502")
    });
    tui.send("r");
    // The second handler never answers: receipt plus the live UI proves there
    // is a request to abandon, rather than a race with starting the worker.
    tui.until("retry pending at tracker", |screen| {
        screen.contains("searching")
            && !screen.contains("search failed")
            && requests.searches.lock().unwrap().len() == 2
    });
    tui.quit();
    assert_eq!(*requests.searches.lock().unwrap(), ["failure", "failure"]);
    assert!(requests.grabs.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_blocked_replacement_restores_the_partial_warning() {
    let (server, requests) = fixture().await;
    let mut tui = Pty::start(&server.url, Some("partial"));
    let partial = |screen: &str| {
        screen.contains("witness.film.2024")
            && screen.contains("skipped 1 invalid release row")
            && !screen.contains("cancel search")
            && !screen.contains("searching")
    };
    tui.until_by(
        Instant::now() + COLD_RESULT_DEADLINE,
        "partial result",
        |screen| partial(&screen.contents().to_lowercase()),
    );
    tui.send("/failure\r");
    tui.until("blocked replacement", |screen| {
        screen.contains("searching") && requests.searches.lock().unwrap().len() == 2
    });
    tui.send("\x07");
    tui.until("restored result and warning", partial);
    tui.quit();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paste_is_text_and_only_explicit_confirmation_grabs() {
    let (server, requests) = fixture().await;
    let launched = Instant::now();
    let mut tui = Pty::start(&server.url, Some("success"));
    tui.until_by(
        launched + DEADLINE,
        "fullscreen and bracketed paste ready",
        vt100::Screen::bracketed_paste,
    );
    tui.assert_terminal_owned();
    // The compact table separates the film name from its quality tokens.
    let results = |screen: &str| {
        screen.contains("witness.film.2024")
            && screen.contains("1 of 1")
            && screen.contains("d review")
    };
    // A partial row can expose grab before search completion resets focus.
    tui.until_by(
        launched + COLD_RESULT_DEADLINE,
        "settled result row",
        |screen| {
            let screen = screen.contents().to_lowercase();
            results(&screen)
                && !screen.contains("searching")
                && !screen.contains("cancel search")
                && screen.lines().any(|line| {
                    line.contains("witness.film.2024")
                        && line.contains("1080p web-dl")
                        && line.contains("42")
                })
        },
    );
    tui.assert_terminal_owned();

    // Make copy eligible before moving focus. The fixture never supplies a
    // tracker page to open, and the private PTY never handles clipboard OSCs.
    tui.send("\r");
    tui.until("release details", |screen| screen.contains(HASH));
    tui.send("/q\x1b[200~dDco?yq\n\x1b[201~");
    tui.until("typing and paste edited the query", |screen| {
        screen.contains("qddco?yq")
            && !screen.contains("keyboard shortcuts")
            && !screen.contains("grab 1 release?")
            && !screen.contains("session grab log")
    });
    assert!(tui.parser.screen().contents().contains("qdDco?yq"));
    assert_eq!(*requests.searches.lock().unwrap(), ["success"]);
    assert!(requests.grabs.lock().unwrap().is_empty());
    tui.press_escape();
    tui.until("focus returned to results", results);
    tui.send("?");
    tui.until("help", |screen| screen.contains("keyboard shortcuts"));
    tui.press_escape();
    tui.until("help dismissed", |screen| {
        results(screen) && !screen.contains("keyboard shortcuts")
    });

    let title = TITLE.to_lowercase();
    let confirming = |screen: &str| {
        screen.contains("grab 1 release?") && screen.contains("n cancel") && screen.contains(&title)
    };
    // One write per attempt: the answer is queued before the question
    // reaches the terminal, even when d ends a 12-byte read, a paste
    // forces another read, or Enter would activate the focused Grab.
    for (keys, cancel) in [
        ("dy", "\x1b[200~y\r\x1b[201~\r"),
        ("kkkkkkkkkkkdy", "\r"),
        ("kkkkkkkkkkkd\t\r", "n"),
        // The queued Tab must still move focus: two more return to Cancel.
        ("kkkkkkkkkkkd\t", "\t\t\r"),
        ("d\x1b[200~y\r\x1b[201~y", "\r"),
        // A kitty y (CSI 121u) begun before the flush is not a fresh key.
        ("d\x1b[121", "u\r"),
        ("d\x1b[", "121u\r"),
    ] {
        assert_eq!(tui.master.write(keys.as_bytes()).unwrap(), keys.len());
        tui.until("confirmation", confirming);
        tui.send(cancel);
        tui.until("confirmation cancelled", |screen| {
            results(screen) && !confirming(screen)
        });
        assert!(requests.grabs.lock().unwrap().is_empty(), "{keys:?}");
    }
    // Linux accepts this whole write even though the line discipline can
    // expose only 4095 bytes at a time. The trailing y must not become a
    // fresh answer when the first readable prefix runs out. Other PTYs
    // have smaller queues; still cover several reads on those platforms.
    let padding = if cfg!(target_os = "linux") { 5120 } else { 256 };
    let queued = format!("kkkkkkkkkkkd{}y", "k".repeat(padding));
    tui.queue_while_stopped(queued.as_bytes());
    tui.until("confirmation after resume", confirming);
    tui.send("n");
    tui.until_by(
        Instant::now() + COLD_RESULT_DEADLINE,
        "cancellation after queued input",
        |screen| {
            let text = screen.contents().to_lowercase();
            results(&text) && !confirming(&text)
        },
    );
    assert!(requests.grabs.lock().unwrap().is_empty());

    tui.send("kkkkkkkkkkkdy");
    tui.until("confirmation reopened", confirming);
    tui.confirm_review();
    tui.until("grab finished", |screen| {
        results(screen) && screen.contains("1 grabbed")
    });
    let report = tui.quit();
    assert!(
        report.contains("1 grabbed") && report.contains("0 failed"),
        "missing stdout grab report after teardown: {report:?}"
    );
    let grabs = requests.grabs.lock().unwrap();
    assert_eq!(grabs.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&grabs[0]).unwrap(),
        json!({"guid": GUID, "indexerId": 1})
    );
    assert_eq!(*requests.searches.lock().unwrap(), ["success"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omitted_history_keeps_queries_off_disk() {
    let (server, _) = fixture().await;
    let mut tui = Pty::start_with_config(&server.url, Some("success"), "");
    tui.until_by(
        Instant::now() + COLD_RESULT_DEADLINE,
        "query loaded",
        |screen| {
            screen
                .contents()
                .to_lowercase()
                .contains("witness.film.2024")
        },
    );
    tui.send("q");
    assert!(tui.wait_for_exit("quit").success());
    let state = tui.root.path().join("state/trova");
    assert!(!state.join("history").exists());
    assert!(!state.join("history.lock").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quit_with_history_locked_elsewhere_restores_then_warns() {
    let (server, requests) = fixture().await;
    let mut tui = Pty::start_with_config(&server.url, None, "airdates = false\nhistory = true\n");
    tui.until("idle splash", |screen| screen.contains("prowlarr ok"));
    // Another session holds the history lock for the rest of this test.
    let state = tui.root.path().join("state/trova");
    fs::create_dir_all(&state).unwrap();
    let snapshot = br#"["older"]"#;
    fs::write(state.join("history"), snapshot).unwrap();
    let lock = File::create(state.join("history.lock")).unwrap();
    lock.lock().unwrap();
    tui.send("success\r");
    tui.until_by(
        Instant::now() + COLD_RESULT_DEADLINE,
        "search results",
        |screen| {
            let screen = screen.contents().to_lowercase();
            screen.contains("witness.film.2024") && !screen.contains("searching")
        },
    );
    // Exits 0 with the terminal restored, without waiting for the lock.
    tui.send("q");
    let status = tui.wait_for_exit("quit");
    assert!(status.success(), "exit {status}: {}", tui.diagnostic());
    assert!(tui.terminal_restored(), "{}", tui.diagnostic());
    let stderr = fs::read_to_string(tui.root.path().join("stderr")).unwrap();
    assert_eq!(
        stderr.trim(),
        "warning: query history may not have been saved"
    );
    assert_eq!(fs::read(state.join("history")).unwrap(), snapshot);
    assert_eq!(*requests.searches.lock().unwrap(), ["success"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_sigint_restores_idle_terminal() {
    let (server, requests) = fixture().await;
    let mut tui = Pty::start(&server.url, None);
    tui.until("idle splash", |screen| screen.contains("prowlarr ok"));
    tui.assert_terminal_owned();

    let signal_at = tui.interrupt();
    let status = tui.wait_for_exit("idle SIGINT");
    assert_eq!(status.code(), Some(0), "idle SIGINT: {status}");
    assert_eq!(tui.interrupt_report(signal_at), "");
    assert!(requests.grabs.lock().unwrap().is_empty());
}

/// Launch on the `success` search and confirm a grab of its result: its
/// POST has reached the fixture, which holds the response.
async fn confirm_a_held_grab(url: &str, requests: &Requests) -> Pty {
    let launched = Instant::now();
    let mut tui = Pty::start(url, Some("success"));
    tui.until_by(
        launched + DEADLINE,
        "fullscreen and bracketed paste ready",
        vt100::Screen::bracketed_paste,
    );
    tui.assert_terminal_owned();
    tui.until_by(
        launched + COLD_RESULT_DEADLINE,
        "settled result row before grab",
        |screen| {
            let screen = screen.contents().to_lowercase();
            screen.contains("1 of 1")
                && screen.contains("d review")
                && !screen.contains("searching")
                && !screen.contains("cancel search")
                && screen.lines().any(|line| {
                    line.contains("witness.film.2024")
                        && line.contains("1080p web-dl")
                        && line.contains("42")
                })
        },
    );
    tui.send("d");
    let title = TITLE.to_lowercase();
    tui.until("confirmation", |screen| {
        screen.contains("grab 1 release?") && screen.contains("n cancel") && screen.contains(&title)
    });
    assert!(requests.grabs.lock().unwrap().is_empty());
    tui.confirm_review();
    tokio::time::timeout(DEADLINE, requests.grab_received.notified())
        .await
        .expect("confirmed grab never reached loopback");
    assert_eq!(requests.grabs.lock().unwrap().len(), 1);
    tui.assert_terminal_owned();
    tui
}

async fn interrupt_held_grab(signal: Signal, response: StatusCode, code: i32, summary: &str) {
    let (release, held) = oneshot::channel();
    let (server, requests) = fixture_with_held_grab(Some((held, response))).await;
    let mut tui = confirm_a_held_grab(&server.url, &requests).await;

    let signal_at = tui.output.len();
    kill_process(Pid::from_child(&tui.child), signal).unwrap();
    tui.wait_for(
        Instant::now() + DEADLINE,
        "terminal restoration while the POST response is held",
        Pty::terminal_restored,
    );
    assert!(
        tui.child.try_wait().unwrap().is_none(),
        "exited before the POST response"
    );
    assert_eq!(
        tui.interrupt_report(signal_at),
        "",
        "reported before the POST response"
    );
    assert!(!String::from_utf8_lossy(&tui.output[signal_at..]).contains(summary));
    release.send(()).expect("the held POST was abandoned");

    let status = tui.wait_for_exit("signal with confirmed grab");
    if signal == Signal::INT {
        assert_eq!(
            status.code(),
            Some(code),
            "SIGINT with confirmed grab: {status}"
        );
    } else {
        assert_eq!(status.signal(), Some(signal.as_raw()));
    }
    let report = tui.interrupt_report(signal_at);
    assert_eq!(
        report.lines().next(),
        Some(summary),
        "unexpected report: {report:?}"
    );
    if response == StatusCode::FORBIDDEN {
        assert!(
            report.contains(TITLE) && report.contains("HTTP 403"),
            "unexpected report: {report:?}"
        );
    } else {
        assert_eq!(report, format!("{summary}\r\n  ✓ 1. {TITLE}"));
    }
    let grabs = requests.grabs.lock().unwrap();
    assert_eq!(grabs.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&grabs[0]).unwrap(),
        json!({"guid": GUID, "indexerId": 1})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_sigint_drains_a_successful_grab_after_teardown() {
    interrupt_held_grab(
        Signal::INT,
        StatusCode::NO_CONTENT,
        0,
        "1 grabbed, 0 failed",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn termination_reports_a_confirmed_grab_before_signal_exit() {
    interrupt_held_grab(
        Signal::TERM,
        StatusCode::NO_CONTENT,
        0,
        "1 grabbed, 0 failed",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_sigint_reports_a_failed_grab_after_teardown() {
    interrupt_held_grab(Signal::INT, StatusCode::FORBIDDEN, 1, "0 grabbed, 1 failed").await;
}

/// External SIGINT with a confirmed grab held and a replacement search
/// still listing its indexers: the search ends with the screen, so it asks
/// Prowlarr for nothing more while the grab finishes; the grab posts once
/// and its report and exit status are as usual.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_sigint_ends_a_running_search_before_draining_a_grab() {
    let (release_grab, held) = oneshot::channel();
    let (server, requests) = fixture_with_held_grab(Some((held, StatusCode::NO_CONTENT))).await;
    let mut tui = confirm_a_held_grab(&server.url, &requests).await;
    let (release_listing, listing) = oneshot::channel();
    *requests.held_listing.lock().unwrap() = Some(listing);
    // Ctrl+G leaves the progress dialog; the replacement search starts.
    tui.send("\x07/replacement\r");
    // Drawing goes on meanwhile: keep reading the display.
    tui.wait_for(
        Instant::now() + DEADLINE,
        "the replacement search listing indexers",
        |_| requests.listing_held.load(Ordering::SeqCst),
    );

    let signal_at = tui.interrupt();
    tui.wait_for(
        Instant::now() + DEADLINE,
        "SIGINT terminal restoration while the POST response is held",
        Pty::terminal_restored,
    );
    assert!(
        tui.child.try_wait().unwrap().is_none(),
        "exited before the POST response"
    );
    // The listing answers now (unless the search dropped it): a search
    // still running would go on to search.
    let _ = release_listing.send(());
    let quiet = Instant::now() + Duration::from_millis(500);
    while Instant::now() < quiet {
        tui.pump(&TICK);
    }
    assert_eq!(*requests.searches.lock().unwrap(), ["success"]);
    release_grab.send(()).expect("the held POST was abandoned");

    let status = tui.wait_for_exit("SIGINT with confirmed grab");
    assert_eq!(status.code(), Some(0), "{status}: {}", tui.diagnostic());
    assert_eq!(
        tui.interrupt_report(signal_at),
        format!("1 grabbed, 0 failed\r\n  ✓ 1. {TITLE}")
    );
    assert_eq!(requests.grabs.lock().unwrap().len(), 1);
    assert_eq!(*requests.searches.lock().unwrap(), ["success"]);
}

/// The results table's pointer input through the real binary: the terminal
/// is asked for press-and-release reports in SGR form only; the wheel over
/// the rows or the right padding moves the viewport, a release on a row
/// after a press on the table moves the cursor and then toggles the
/// details; motion, other buttons, stray releases and a key release act on
/// nothing, and the padding is no row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_pointer_input_scrolls_and_selects_and_nothing_else_acts() {
    let (server, requests) = fixture().await;
    let launched = Instant::now();
    let mut tui = Pty::start(&server.url, Some("big"));
    tui.until_by(launched + COLD_RESULT_DEADLINE, "settled rows", |screen| {
        let screen = screen.contents().to_lowercase();
        screen.contains("of 60") && screen.contains("d review") && !screen.contains("searching")
    });
    tui.assert_terminal_owned();
    let output = String::from_utf8_lossy(&tui.output).into_owned();
    assert_eq!(output.matches(POINTER_ON).count(), 1);
    for mode in ["1002", "1003", "1005", "1015", "1016"] {
        assert!(!output.contains(&format!("\x1b[?{mode}h")), "mode {mode}");
    }
    // Only the details show a whole title.
    let details = |n: u32| format!("Browse.Film.{n:03}.1080p.WEB-DL.x265.AAC");
    tui.send("\r");
    tui.until("details", |screen| {
        screen.contains(&details(59).to_lowercase())
    });
    let header = tui
        .parser
        .screen()
        .contents()
        .lines()
        .position(|l| l.contains("Title") && l.contains("Age"))
        .expect("table header");
    let header = u16::try_from(header).unwrap();
    let pad = COLS.get() - 1;
    let first = |screen: &vt100::Screen| {
        let line = screen
            .contents()
            .lines()
            .nth(usize::from(header) + 1)?
            .to_owned();
        line.split_whitespace().next().map(str::to_owned)
    };
    // Header and body rows: the padding cell is blank.
    for row in header..header + 10 {
        let cell = tui.parser.screen().cell(row, pad).unwrap();
        assert!(
            cell.contents().trim().is_empty() && !cell.inverse(),
            "row {row}"
        );
    }
    assert_eq!(first(tui.parser.screen()).as_deref(), Some("1"));
    let expect = |tui: &mut Pty, sent: String, state: &str, top: &str, open: Option<u32>| {
        tui.send(&sent);
        tui.until_by(Instant::now() + DEADLINE, state, |screen| {
            let text = screen.contents();
            first(screen).as_deref() == Some(top)
                && open.is_none_or(|n| text.contains(&details(n)))
                && (open.is_some() || !text.contains("1080p.WEB-DL.x265.AAC"))
        });
    };
    // SGR rows and columns are one-based: body row n is at header + 2 + n,
    // the padding at column COLS.
    let (x, c, row) = (pad + 1, 31, |n: u16| header + 2 + n);
    let click = |column: u16, row: u16| format!("\x1b[<0;{column};{row}M\x1b[<0;{column};{row}m");
    // A stray release, motion, a right click and a shift wheel do nothing;
    // the wheel scrolls two rows. The cursor and details follow the top
    // edge to row 3, then stay there while that row is still visible.
    let strays = format!(
        "\x1b[<0;{c};{r}m\x1b[<35;{c};{r}M\x1b[<2;{c};{r}M\x1b[<2;{c};{r}m\x1b[<69;{c};{r}M",
        r = row(3)
    );
    expect(
        &mut tui,
        format!("{strays}\x1b[<65;{c};{}M", row(4)),
        "wheel down",
        "3",
        Some(57),
    );
    expect(
        &mut tui,
        format!("\x1b[<64;{x};{}M", row(4)),
        "wheel up over the padding",
        "1",
        Some(57),
    );
    expect(
        &mut tui,
        format!("\x1b[<65;{x};{}M", row(4)),
        "wheel down over the padding",
        "3",
        Some(57),
    );
    tui.until_by(Instant::now() + DEADLINE, "cursor on row 3", |screen| {
        screen.cell(header + 1, 18).unwrap().inverse()
    });
    // A key release (kitty flags would report it as `CSI 103;1:3 u`) is not
    // a g: the next j moves from row 3 to row 4 without scrolling.
    expect(
        &mut tui,
        "\x1b[103;1:3uj".into(),
        "next visible row",
        "3",
        Some(56),
    );
    expect(&mut tui, "g".into(), "top restored", "1", Some(59));
    // A release on a row selects it; on the cursor's row it closes the
    // details, and a release on the padding is no row's.
    expect(&mut tui, click(c, row(4)), "row click", "1", Some(55));
    expect(&mut tui, click(x, row(4)), "padding click", "1", Some(55));
    expect(&mut tui, click(c, row(4)), "second click", "1", None);
    // A press on the padding released on a row selects the release's row;
    // a press on a row released on the padding, and a stray release after
    // it, select nothing.
    tui.send(&format!(
        "\x1b[<0;{c};{a}M\x1b[<32;{x};{b}M\x1b[<0;{x};{b}m\x1b[<0;{c};{b}m",
        a = row(2),
        b = row(6)
    ));
    expect(&mut tui, "\r".into(), "details again", "1", Some(55));
    expect(
        &mut tui,
        format!(
            "\x1b[<0;{x};{}M\x1b[<32;{c};{r}M\x1b[<0;{c};{r}m",
            row(1),
            r = row(7)
        ),
        "padding press, row release",
        "1",
        Some(52),
    );
    let screen = tui.quit();
    assert!(!screen.contains('▪'), "a pick");
    assert!(requests.grabs.lock().unwrap().is_empty());
    assert_eq!(*requests.searches.lock().unwrap(), ["big"]);
}
