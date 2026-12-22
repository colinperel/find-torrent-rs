//! Modal dialogs over the main screen: one stack, its key dispatch, worker
//! messages and drawing.
//!
//! [`Workflows`] is the app's single handle on everything modal: the grab
//! batches, Up Next, and the dialogs on top of the main screen. While
//! [`Workflows::is_open`] the stack owns every key except the app's quit
//! shortcuts (Ctrl+Q / Ctrl+C), which the app routes to
//! [`Workflows::quit_guarded`] first. Workers never touch state: they post a
//! [`WorkflowMsg`] through the [`Mailbox`], and the app hands it to
//! [`Workflows::apply`] on its own thread. Every call returns the
//! [`Effect`]s the app must carry out.

pub(crate) mod chrome;
mod grab;
mod help;
mod history;
pub(crate) mod options;

#[cfg(test)]
pub(crate) mod fake;

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{Frame, layout::Rect};
use time::Date;

pub use chrome::Scroll;
pub use grab::{ConfirmGrab, GrabLog, GrabProgress, QuitGuard};
pub use help::Help;
#[cfg(test)]
pub use help::help_keymap;
pub use history::HistorySearch;

use grab::ConfirmReply;
use history::HistoryReply;

use crate::client::ProwlarrClient;
use crate::library::LibraryScan;
use crate::models::{Magnitude, Release};
use crate::tui::controls::logical_key;
use crate::tui::grabbing::{GrabBatch, GrabController, GrabMsg, QuitChoice};
use crate::tui::search::Spawn;
use crate::tui::state::{ResultRow, SearchOutcome};
use crate::tui::up_next::{ScheduleDetails, UpNext, UpNextHost, UpNextMsg, UpNextReply};

/// The default lifetime of a toast, in seconds.
const TOAST_SECONDS: u64 = 5;
const HISTORY_EMPTY_SECONDS: u64 = 3;

/// The key a plain binding (`y`, `q`, `D`, Enter, Shift+Tab) takes: the
/// logical key with no modifiers left. Alt+q, Shift+y (an explicitly
/// shifted lowercase letter), Ctrl+Enter and the like answer nothing.
pub(crate) fn plain(key: &KeyEvent) -> Option<KeyCode> {
    logical_key(key)
        .filter(|&(_, mods)| mods.is_empty())
        .map(|(code, _)| code)
}

/// Exactly Ctrl+`c` (a lowercase letter).
pub(crate) fn ctrl(key: &KeyEvent, c: char) -> bool {
    logical_key(key) == Some((KeyCode::Char(c), KeyModifiers::CONTROL))
}

/// The screen the dialogs are laid out on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModalCx {
    pub width: u16,
    pub height: u16,
}

impl ModalCx {
    fn screen(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
}

/// A worker → foreground message.
pub enum WorkflowMsg {
    Grab(GrabMsg),
    UpNext(UpNextMsg),
}

impl std::fmt::Debug for WorkflowMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Grab(msg) => write!(f, "Grab({})", msg.kind()),
            Self::UpNext(msg) => f.debug_tuple("UpNext").field(msg).finish(),
        }
    }
}

/// Delivers a worker's message to the app thread; must not block.
pub type Mailbox = Arc<dyn Fn(WorkflowMsg) + Send + Sync>;

/// What the app does after a workflow call, in order.
pub enum Effect {
    /// A toast.
    Notify {
        message: String,
        warning: bool,
        seconds: u64,
    },
    /// A batch started: run the shared wait spinner.
    GrabStarted,
    /// A new content checkmark changes the result table.
    GrabMarked,
    /// The batch ended: clear `batch.picks()`, set the status line to
    /// `grab_result_line(batch)` and toast "picks cleared".
    GrabFinished(Arc<GrabBatch>),
    /// Leave with `Workflows::exit_code()` and print the reports.
    Exit,
    /// Ctrl+R chose a query: put it in the query field and submit it.
    RunHistoryQuery(String),
    /// Up Next opened a show's cached result: show it without a request.
    OpenEpisodeResults(Box<SearchOutcome>),
}

impl std::fmt::Debug for Effect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Notify {
                message,
                warning,
                seconds,
            } => f
                .debug_struct("Notify")
                .field("message", message)
                .field("warning", warning)
                .field("seconds", seconds)
                .finish(),
            Self::GrabStarted => f.write_str("GrabStarted"),
            Self::GrabMarked => f.write_str("GrabMarked"),
            Self::GrabFinished(_) => f.write_str("GrabFinished"),
            Self::Exit => f.write_str("Exit"),
            Self::RunHistoryQuery(query) => f.debug_tuple("RunHistoryQuery").field(query).finish(),
            Self::OpenEpisodeResults(_) => f.write_str("OpenEpisodeResults"),
        }
    }
}

pub(crate) fn toast(message: impl Into<String>, seconds: u64) -> Effect {
    Effect::Notify {
        message: message.into(),
        warning: false,
        seconds,
    }
}

/// One dialog on the stack.
pub enum Modal {
    ConfirmGrab(ConfirmGrab),
    GrabProgress(GrabProgress),
    GrabLog(GrabLog),
    QuitGuard(QuitGuard),
    Help(Help),
    HistorySearch(HistorySearch),
    UpNext(Box<UpNext>),
    ScheduleDetails(ScheduleDetails),
}

/// The dialogs over the main screen, bottom first.
#[derive(Default)]
pub struct ModalStack {
    modals: Vec<Modal>,
}

impl ModalStack {
    pub fn is_empty(&self) -> bool {
        self.modals.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.modals.len()
    }

    pub fn top(&self) -> Option<&Modal> {
        self.modals.last()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Modal> {
        self.modals.iter()
    }

    pub(crate) fn push(&mut self, modal: Modal) {
        self.modals.push(modal);
    }

    pub(crate) fn pop(&mut self) -> Option<Modal> {
        self.modals.pop()
    }

    fn top_mut(&mut self) -> Option<&mut Modal> {
        self.modals.last_mut()
    }

    fn up_next(&self) -> Option<&UpNext> {
        self.modals.iter().find_map(|modal| match modal {
            Modal::UpNext(up_next) => Some(&**up_next),
            _ => None,
        })
    }

    fn up_next_mut(&mut self) -> Option<&mut UpNext> {
        self.modals.iter_mut().find_map(|modal| match modal {
            Modal::UpNext(up_next) => Some(&mut **up_next),
            _ => None,
        })
    }
}

/// What the workflows need from the app, once.
pub struct WorkflowDeps {
    /// A client used only for grabs, so abandoned searches cannot starve them.
    pub grab_client: ProwlarrClient,
    /// The client for Up Next's episode searches.
    pub search_client: ProwlarrClient,
    /// Rows per indexer request.
    pub limit: Magnitude,
    /// The TVmaze base URL, or `None` when air dates are disabled.
    pub tvmaze_url: Option<String>,
    /// Optional disk path for the persistent TVmaze schedule cache.
    pub tvmaze_cache_path: Option<PathBuf>,
    pub spawn: Spawn,
    pub post: Mailbox,
}

/// Grabs, Up Next and the dialogs over the main screen.
pub struct Workflows {
    modals: ModalStack,
    grabs: GrabController,
    up_next: UpNextHost,
}

impl Workflows {
    pub fn new(deps: WorkflowDeps) -> Self {
        let post = deps.post.clone();
        let grabs = GrabController::new(
            deps.grab_client,
            deps.spawn.clone(),
            Arc::new(move |msg| post(WorkflowMsg::Grab(msg))),
        );
        let up_next = UpNextHost::new(
            deps.search_client,
            deps.limit,
            deps.tvmaze_url,
            deps.tvmaze_cache_path,
            deps.spawn,
            deps.post,
        );
        Self {
            modals: ModalStack::default(),
            grabs,
            up_next,
        }
    }

    /// Count of ungrabbed ready shows once Up Next has checked dates for this
    /// library snapshot, day, and indexer.
    pub fn up_next_ready_count(
        &self,
        library: Option<&Arc<LibraryScan>>,
        today: Date,
        indexer: Option<&str>,
    ) -> Option<usize> {
        self.up_next
            .ready_count(self.modals.up_next(), library, today, indexer)
    }

    /// Mark an Up Next show's covered ready episodes as grabbed (`✓`) after a successful grab.
    pub fn mark_up_next_grabbed(
        &mut self,
        coverages: Vec<(crate::library::ReleaseCoverage, Date)>,
    ) {
        self.up_next
            .mark_grabbed(self.modals.up_next_mut(), coverages);
    }

    /// Any dialog is open: it owns the keys, and the app draws no cursor.
    pub fn is_open(&self) -> bool {
        !self.modals.is_empty()
    }

    pub fn modals(&self) -> &ModalStack {
        &self.modals
    }

    pub fn grabs(&self) -> &GrabController {
        &self.grabs
    }

    /// 1 when a confirmed row failed or was never sent.
    pub fn exit_code(&self) -> u8 {
        self.grabs.exit_code()
    }

    /// Only the grab progress dialog animates, while its row is sending.
    #[cfg(test)]
    pub fn animating(&self) -> bool {
        matches!(self.modals.top(), Some(Modal::GrabProgress(progress)) if progress.animating())
    }

    /// Advance the visible spinner (every 0.1s); `true` when it moved.
    pub fn tick(&mut self) -> bool {
        match self.modals.top_mut() {
            Some(Modal::GrabProgress(progress)) => progress.tick(),
            _ => false,
        }
    }

    // ── openers ──────────────────────────────────────────────────────

    /// Ask before grabbing `picks`; nothing is sent unless it answers yes.
    pub fn confirm_grab(
        &mut self,
        picks: &[ResultRow],
        library_match: &dyn Fn(&Release) -> Option<String>,
    ) {
        self.grabs.confirm(&mut self.modals, picks, library_match);
    }

    pub(super) fn review_airdates(
        &mut self,
        schedule: &crate::search::ScheduleStatus,
        today: Date,
    ) -> bool {
        match self.modals.top_mut() {
            Some(Modal::ConfirmGrab(review)) => review.update_airdates(schedule, today),
            _ => false,
        }
    }

    pub(super) fn review_ownership(&mut self, lookup: impl Fn(&Release) -> Option<String>) {
        if let Some(Modal::ConfirmGrab(review)) = self.modals.top_mut() {
            review.update_ownership(lookup);
        }
    }

    /// `d` while a batch runs: show its progress again.
    pub fn show_progress(&mut self) {
        self.grabs.show_progress(&mut self.modals);
    }

    /// `D`: every batch this session.
    pub fn show_log(&mut self) -> Vec<Effect> {
        self.grabs.show_log(&mut self.modals)
    }

    /// `q`, Ctrl+Q and Ctrl+C, from anywhere.
    pub fn quit_guarded(&mut self) -> Vec<Effect> {
        self.grabs.quit_guarded(&mut self.modals)
    }

    pub fn open_help(&mut self) {
        self.modals.push(Modal::Help(Help::default()));
    }

    /// Ctrl+R. `entries` oldest first; `initial` is the query field's text
    /// when it has focus.
    pub fn open_history(&mut self, entries: &[String], initial: &str) -> Vec<Effect> {
        if entries.is_empty() {
            return vec![toast("query history is empty", HISTORY_EMPTY_SECONDS)];
        }
        self.modals
            .push(Modal::HistorySearch(HistorySearch::new(entries, initial)));
        Vec::new()
    }

    /// Ctrl+N. Never contacts TVmaze or Prowlarr by itself.
    pub fn open_up_next(
        &mut self,
        library: Option<&Arc<LibraryScan>>,
        rescanning: bool,
        today: Date,
        indexer: Option<&str>,
    ) -> Vec<Effect> {
        match self.up_next.open(library, rescanning, today, indexer) {
            Ok(up_next) => {
                self.modals.push(Modal::UpNext(Box::new(up_next)));
                Vec::new()
            }
            Err(message) => vec![toast(message, TOAST_SECONDS)],
        }
    }

    /// The app is exiting: stop Up Next's work and ignore later replies.
    /// A running grab is never cancelled here; the quit guard decides that.
    pub fn shutdown(&mut self) {
        while let Some(modal) = self.modals.pop() {
            self.closed(modal);
        }
        self.up_next.shutdown();
    }

    // ── input ────────────────────────────────────────────────────────

    /// A key while a dialog is open. `clipboard` is the app's local
    /// clipboard, for cut and paste in the history filter.
    pub fn handle_key(
        &mut self,
        key: KeyEvent,
        cx: &ModalCx,
        clipboard: &mut String,
    ) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        let screen = cx.screen();
        let mut effects = Vec::new();
        let Some(top) = self.modals.top_mut() else {
            return effects;
        };
        // The history filter edits with modified keys; every other dialog
        // binds unmodified keys only.
        if let Modal::HistorySearch(history) = top {
            match history.key(key, clipboard, screen) {
                HistoryReply::Stay => {}
                HistoryReply::Close => self.close_top(),
                HistoryReply::Run(query) => {
                    self.close_top();
                    effects.push(Effect::RunHistoryQuery(query));
                }
            }
            return effects;
        }
        let Some(code) = plain(&key) else {
            return effects;
        };
        use crossterm::event::KeyCode::{Char, Enter, Esc};
        match top {
            Modal::ConfirmGrab(confirm) => {
                if let ConfirmReply::Answer(yes) = confirm.key(code, screen) {
                    let Some(Modal::ConfirmGrab(confirm)) = self.modals.pop() else {
                        unreachable!()
                    };
                    let (send, shared) = confirm.into_plan();
                    effects.extend(self.grabs.confirmed(&mut self.modals, send, shared, yes));
                }
            }
            Modal::GrabProgress(progress) => match code {
                Esc | Enter => self.close_top(),
                Char('q') => effects.extend(self.grabs.quit_guarded(&mut self.modals)),
                code => {
                    let sheet = progress.sheet(screen);
                    progress
                        .scroll_mut()
                        .key(code, sheet.body_rows(), sheet.body_len());
                }
            },
            Modal::GrabLog(log) => match code {
                Esc | Enter | Char('q' | 'D') => self.close_top(),
                code => {
                    let sheet = log.sheet(screen);
                    log.scroll_mut()
                        .key(code, sheet.body_rows(), sheet.body_len());
                }
            },
            Modal::QuitGuard(_) => {
                let choice = match code {
                    Enter => Some(QuitChoice::Wait),
                    Char('q') => Some(QuitChoice::Now),
                    Esc => Some(QuitChoice::Stay),
                    _ => None,
                };
                if let Some(choice) = choice {
                    self.close_top();
                    effects.extend(self.grabs.decided(choice));
                }
            }
            Modal::Help(help) => {
                if help.key(code, screen) {
                    self.close_top();
                }
            }
            Modal::HistorySearch(_) => unreachable!("handled above"),
            Modal::UpNext(up_next) => match self.up_next.key(up_next, code, screen) {
                UpNextReply::Stay => {}
                UpNextReply::Close => self.close_top(),
                UpNextReply::Open(outcome) => {
                    self.close_top();
                    effects.push(Effect::OpenEpisodeResults(outcome));
                }
                UpNextReply::Details(details) => self.modals.push(Modal::ScheduleDetails(details)),
            },
            Modal::ScheduleDetails(details) => {
                if details.key(code, screen) {
                    self.close_top();
                }
            }
        }
        effects
    }

    /// A bracketed paste while a dialog is open: text for the history
    /// filter only, never a run of shortcut keys.
    pub fn paste(&mut self, text: &str) {
        if let Some(Modal::HistorySearch(history)) = self.modals.top_mut() {
            history.paste(text);
        }
    }

    /// Apply a worker message on the app thread.
    pub fn apply(&mut self, msg: WorkflowMsg) -> Vec<Effect> {
        match msg {
            WorkflowMsg::Grab(msg) => self.grabs.apply(&mut self.modals, msg),
            WorkflowMsg::UpNext(msg) => {
                let is_top = matches!(self.modals.top(), Some(Modal::UpNext(_)));
                if let Some(outcome) = self.up_next.apply(self.modals.up_next_mut(), msg, is_top) {
                    if matches!(self.modals.top(), Some(Modal::UpNext(_))) {
                        self.close_top();
                    }
                    return vec![Effect::OpenEpisodeResults(outcome)];
                }
                Vec::new()
            }
        }
    }

    /// Pop the top dialog. A progress dialog uncovered after its batch
    /// succeeded closes too: the status line already says so.
    fn close_top(&mut self) {
        if let Some(modal) = self.modals.pop() {
            self.closed(modal);
        }
        while let Some(Modal::GrabProgress(progress)) = self.modals.top() {
            // Only once its finish is applied: until then the batch runs.
            if self.grabs.is_active(progress.batch()) || !progress.batch().all_succeeded() {
                break;
            }
            self.modals.pop();
        }
    }

    fn closed(&mut self, modal: Modal) {
        if let Modal::UpNext(up_next) = modal {
            self.up_next.closed(*up_next);
        }
    }

    // ── drawing ──────────────────────────────────────────────────────

    #[cfg(unix)]
    pub(super) fn confirmation(&mut self) -> Option<&mut ConfirmGrab> {
        match self.modals.top_mut() {
            Some(Modal::ConfirmGrab(confirm)) => Some(confirm),
            _ => None,
        }
    }

    /// After the terminal flushes, only the topmost dialog was reviewable.
    pub(super) fn painted(&mut self) {
        if let Some(Modal::ConfirmGrab(confirm)) = self.modals.top_mut() {
            confirm.painted();
        }
    }

    /// Draw every open dialog over the main screen, bottom first. The
    /// history filter places the terminal cursor when it has focus.
    pub fn render(&mut self, frame: &mut Frame<'_>, cx: &ModalCx) {
        let screen = cx.screen().intersection(frame.area());
        let mut cursor = None;
        let buf = frame.buffer_mut();
        for modal in &mut self.modals.modals {
            cursor = None;
            match modal {
                Modal::ConfirmGrab(confirm) => confirm.draw(buf, screen),
                Modal::GrabProgress(progress) => {
                    let sheet = progress.sheet(screen);
                    sheet.draw(buf, progress.scroll_mut());
                }
                Modal::GrabLog(log) => {
                    let sheet = log.sheet(screen);
                    sheet.draw(buf, log.scroll_mut());
                }
                Modal::QuitGuard(guard) => guard.sheet(screen).draw(buf, &mut Scroll::default()),
                Modal::Help(help) => {
                    let sheet = help.sheet(screen);
                    sheet.draw(buf, help.scroll_mut());
                }
                Modal::HistorySearch(history) => cursor = history.draw(buf, screen),
                Modal::UpNext(up_next) => up_next.draw(buf, screen),
                Modal::ScheduleDetails(details) => details.draw(buf, screen),
            }
        }
        if let Some(position) = cursor {
            frame.set_cursor_position(position);
        }
    }
}

#[cfg(test)]
#[path = "dialogs/tests.rs"]
mod tests;
