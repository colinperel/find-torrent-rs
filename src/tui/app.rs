//! Foreground coordinator. Workers post facts; only the event loop applies
//! them to the current screen. The same event and draw methods serve a PTY
//! and Ratatui's TestBackend.
mod actions;
mod jobs;
mod screen;
mod scroll;
mod view;

use super::{
    controls::Controls,
    dialogs::{Effect, WorkflowDeps, WorkflowMsg, Workflows},
    grabbing::grab_report_lines,
    history::{HistoryWriter, QueryHistory},
    links::LinkSession,
    rows::{CursorAnchor, RowModel, ViewState, keep_top},
    search::{
        SEARCH_DRAW_INTERVAL, SearchController, SearchMessage, SearchUpdate, paint_now, spawn_on,
    },
    state::{ModeFilters, SearchRequest, SessionState, TuiFilters},
};
use crate::{
    client::ProwlarrClient,
    models::{Magnitude, Settings, invalid_rows_note},
    results::LaunchFilters,
};
use crossterm::event::Event;
use futures_util::FutureExt;
use jobs::{Jobs, ScanOutcome, Update};
use ratatui::{layout::Rect, text::Line};
use std::{
    future::pending,
    io::{self, Write},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, sync::mpsc};

/// Explicit frontend inputs; the keyboard UI never imports the CLI.
pub struct Launch {
    pub query: String,
    pub browse: bool,
    pub indexer: Option<String>,
    pub limit: Magnitude,
    pub show: Option<Magnitude>,
    pub filters: LaunchFilters,
    pub kind_explicit: bool,
    pub no_color: bool,
}

enum Message {
    Search(SearchMessage),
    Workflow(WorkflowMsg),
    Background(Update),
}

fn mailbox<M: Send + 'static>(
    tx: &mpsc::UnboundedSender<Message>,
    wrap: fn(M) -> Message,
) -> Arc<dyn Fn(M) + Send + Sync> {
    let tx = tx.clone();
    Arc::new(move |m| {
        let _ = tx.send(wrap(m));
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum StatusKind {
    Message,
    GrabResult,
    BrowseCue,
    BrowsePrompt,
    NumericError,
    PartialFailure,
}
struct Status {
    line: Line<'static>,
    kind: StatusKind,
    since: Instant,
}
struct Notice {
    text: String,
    warning: bool,
    until: Instant,
}
const SPIN: Duration = Duration::from_millis(100);

/// How the applied results looked when a replacement search started, put
/// back if cancelling or dismissing its failure reverts to them.
struct SavedView {
    /// The applied results' search.
    generation: u64,
    rows: ViewState,
    cursor: Option<CursorAnchor>,
    scroll: scroll::RowScroll,
    details: bool,
}

pub struct App {
    settings: Settings,
    client: ProwlarrClient,
    jobs: Jobs,
    post_background: Arc<dyn Fn(Update) + Send + Sync>,
    mailbox: mpsc::UnboundedReceiver<Message>,
    session: SearchController,
    rows: RowModel,
    filters: ModeFilters,
    controls: Controls,
    workflows: Workflows,
    history: QueryHistory,
    writer: Option<HistoryWriter>,
    history_warned: bool,
    links: LinkSession,
    area: Rect,
    no_color: bool,
    details: bool,
    cursor: usize,
    scroll: scroll::RowScroll,
    saved_view: Option<SavedView>,
    /// A left press on the results table awaits its release.
    pressed: bool,
    /// The results table (header and right padding included), the open
    /// dropdown and the notice, as last drawn.
    results_area: Rect,
    dropdown_area: Rect,
    notice_area: Rect,
    status: Option<Status>,
    notice: Option<Notice>,
    frame: usize,
    next_spin: Option<Instant>,
    next_derive: Option<Instant>,
    chrome_dirty: bool,
    chrome: Option<view::Chrome>,
    table: Option<super::table_view::PreparedTable>,
    exiting: bool,
}

impl App {
    /// Constructing the app builds independent search and grab pools. No
    /// terminal I/O or network jobs start until the caller mounts the screen.
    pub fn new(
        launch: Launch,
        settings: Settings,
        links: LinkSession,
        handle: Handle,
    ) -> Result<Self, String> {
        let client = ProwlarrClient::new(&settings.base_url, &settings.api_key)?;
        let grab = ProwlarrClient::new(&settings.base_url, &settings.api_key)?;
        let (tx, mailbox_rx) = mpsc::unbounded_channel();
        let initial = SearchRequest {
            query: launch.query,
            browse: launch.browse,
            indexer: launch.indexer,
            categories: launch.filters.categories.clone(),
            episode_target: None,
        };
        let filters = ModeFilters::new(
            TuiFilters::from_launch(&launch.filters, launch.kind_explicit),
            initial.browse,
        );
        let controls = Controls::new(&initial, filters.live());
        let spawn = spawn_on(handle.clone());
        let tvmaze_url = settings.tvmaze_url.as_ref().map(ToString::to_string);
        let workflows = Workflows::new(WorkflowDeps {
            grab_client: grab,
            search_client: client.clone(),
            limit: launch.limit.clone(),
            tvmaze_url: tvmaze_url.clone(),
            tvmaze_cache_path: settings.tvmaze_cache_path.clone(),
            post: mailbox(&tx, Message::Workflow),
            spawn: spawn.clone(),
        });
        let session = SearchController::new(
            client.clone(),
            launch.limit,
            initial,
            spawn,
            mailbox(&tx, Message::Search),
            tvmaze_url,
        );
        let rows = RowModel::new(
            launch
                .show
                .as_ref()
                .map_or(20, |n| n.capped_len(usize::MAX)),
            launch.show.is_some(),
        );
        let mut app = Self {
            settings,
            client,
            jobs: Jobs::new(handle),
            post_background: mailbox(&tx, Message::Background),
            mailbox: mailbox_rx,
            session,
            rows,
            filters,
            controls,
            workflows,
            links,
            history: QueryHistory::default(),
            writer: None,
            history_warned: false,
            area: Rect::default(),
            no_color: launch.no_color,
            details: false,
            cursor: 0,
            scroll: scroll::RowScroll::default(),
            saved_view: None,
            pressed: false,
            results_area: Rect::default(),
            dropdown_area: Rect::default(),
            notice_area: Rect::default(),
            status: None,
            notice: None,
            frame: 0,
            next_spin: None,
            next_derive: None,
            chrome_dirty: true,
            chrome: None,
            table: None,
            exiting: false,
        };
        // Read optional local state before the fullscreen owner takes the terminal.
        if app.settings.history
            && let Some(path) = &app.settings.history_path
        {
            match QueryHistory::load(path) {
                Ok(h) => app.history = h,
                Err(message) => app.warn_history(message),
            }
        }
        Ok(app)
    }

    pub fn mount(&mut self, area: Rect) -> io::Result<()> {
        self.area = area;
        self.jobs
            .scan(self.settings.library_roots(), self.post_background.clone())?;
        self.probe();
        let initial = self.session.request();
        if initial.browse || !initial.query.is_empty() {
            self.start(initial.clone());
            self.controls.focus_results(true);
        }
        Ok(())
    }
    fn probe(&mut self) {
        self.jobs
            .probe(self.client.clone(), self.post_background.clone());
    }
    fn warn_history(&mut self, message: &str) {
        if !self.history_warned {
            self.history_warned = true;
            self.notify(message, true, 5);
        }
    }
    fn remember(&mut self, query: &str) {
        self.history.remember(query);
        if self.writer.is_none()
            && let Some(path) = &self.settings.history_path
            && self.settings.history
        {
            let post = self.post_background.clone();
            match HistoryWriter::start(path.clone(), move || post(Update::HistoryWarning)) {
                Ok(writer) => self.writer = Some(writer),
                Err(_) => self.warn_history(super::history::SAVE_WARNING),
            }
        }
        if let Some(w) = &self.writer {
            w.enqueue(query);
        }
    }
    fn notify(&mut self, text: impl Into<String>, warning: bool, seconds: u64) {
        self.notice = Some(Notice {
            text: text.into(),
            warning,
            until: Instant::now() + Duration::from_secs(seconds),
        });
    }
    fn set_status(&mut self, line: impl Into<Line<'static>>, kind: StatusKind) {
        self.status = Some(Status {
            line: line.into(),
            kind,
            since: Instant::now(),
        });
        self.controls.reset_status_scroll();
    }
    fn clear_status(&mut self, kind: StatusKind) {
        if self.status.as_ref().is_some_and(|s| s.kind == kind) {
            self.status = None;
        }
    }
    fn start(&mut self, request: SearchRequest) {
        // A retry or another replacement keeps the view saved for the
        // results it would still revert to.
        match self.session.state() {
            SessionState::Loaded(loaded) => {
                self.saved_view = Some(SavedView {
                    generation: loaded.generation,
                    rows: self.rows.view_state(),
                    cursor: self.rows.anchor(self.cursor),
                    scroll: self.scroll.clone(),
                    details: self.details,
                });
            }
            SessionState::Idle(_) => self.saved_view = None,
            _ => {}
        }
        self.next_derive = None;
        self.details = false;
        self.cursor = 0;
        self.scroll.reset();
        self.rows.reset_view();
        self.controls.enter_request(&request, &mut self.filters);
        if !request.browse && !request.query.is_empty() {
            self.remember(&request.query);
        }
        self.session.start(request);
        self.reset_spinner();
        self.derive(false);
    }
    fn restored(&mut self) {
        self.next_derive = None;
        // Partial rows' picks and toggles go with the reverted search.
        let saved = self.saved_view.take().filter(|saved| {
            matches!(self.session.state(),
                SessionState::Loaded(loaded) if loaded.generation == saved.generation)
        });
        if matches!(self.session.state(), SessionState::Loaded(_)) {
            self.controls.sync_request(
                self.session.request(),
                &mut self.filters,
                &mut self.history,
            );
        }
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.kind != StatusKind::GrabResult)
        {
            self.status = None;
        }
        self.sync_spinner();
        let Some(saved) = saved else {
            self.rows.reset_view();
            self.derive(false);
            return;
        };
        self.rows.restore_view(saved.rows);
        self.derive(false);
        self.cursor = self.rows.anchor_index(saved.cursor.as_ref());
        self.details = saved.details;
        self.controls.reset_details_scroll();
        self.scroll = saved.scroll;
    }
    fn derive(&mut self, follow_top: bool) {
        self.chrome_dirty = true;
        let anchor = self.rows.anchor(self.cursor);
        let anchor = if follow_top {
            keep_top(anchor, self.cursor)
        } else {
            anchor
        };
        self.rows
            .derive(self.session.outcome(), self.filters.live());
        self.cursor = self.rows.anchor_index(anchor.as_ref());
        self.table = None;
        self.scroll.reset();
        self.sync_browse_cue();
    }
    /// Move the cursor to `row`; its row shows at the next frame.
    fn set_cursor(&mut self, row: usize) {
        if self.cursor != row {
            self.cursor = row;
            self.controls.reset_details_scroll();
            self.scroll.follow();
        }
    }
    fn sync_browse_cue(&mut self) {
        if !self.session.request().browse
            || !matches!(self.session.state(), SessionState::Loaded(_))
        {
            return;
        }
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.kind != StatusKind::BrowseCue)
        {
            return;
        }
        let count = self.rows.in_library_count();
        if count > 0 && !self.filters.live().hide_in_library {
            self.set_status(
                Line::styled(
                    format!("{count} owned — l hides them"),
                    super::presentation::WARNING,
                ),
                StatusKind::BrowseCue,
            );
        } else {
            self.clear_status(StatusKind::BrowseCue);
        }
    }
    fn reset_spinner(&mut self) {
        self.frame = 0;
        self.next_spin = Some(Instant::now() + SPIN);
    }
    fn sync_spinner(&mut self) {
        if self.session.searching().is_none() && !self.workflows.grabs().running() {
            self.next_spin = None;
        } else if self.next_spin.is_none() {
            self.reset_spinner();
        }
    }
    fn deadline(&self) -> Option<Instant> {
        [
            self.next_spin,
            self.next_derive,
            self.notice.as_ref().map(|n| n.until),
        ]
        .into_iter()
        .flatten()
        .min()
    }
    pub fn tick(&mut self, now: Instant) {
        if self.next_derive.is_some_and(|due| due <= now) {
            self.next_derive = None;
            self.derive(true);
        }
        if self.next_spin.is_some_and(|due| due <= now) {
            self.frame = (self.frame + 1) % super::presentation::SPINNER_FRAMES.len();
            self.workflows.tick();
            self.next_spin = Some(now + SPIN);
            self.sync_spinner();
        }
        if self.notice.as_ref().is_some_and(|n| n.until <= now) {
            self.notice = None;
        }
    }
    fn search_update(&mut self, update: SearchUpdate) -> bool {
        match update {
            SearchUpdate::Progressed => {
                if self
                    .session
                    .searching()
                    .is_some_and(|s| paint_now(s, self.rows.outcome()))
                {
                    self.next_derive = None;
                    self.derive(true);
                } else {
                    self.next_derive
                        .get_or_insert_with(|| Instant::now() + SEARCH_DRAW_INTERVAL);
                    return false;
                }
            }
            SearchUpdate::Landed { finished } | SearchUpdate::Failed { finished } => {
                self.next_derive = None;
                self.sync_spinner();
                let keep = self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.kind == StatusKind::GrabResult && s.since > finished.since);
                if !keep {
                    self.status = None;
                }
                let landed = matches!(self.session.state(), SessionState::Loaded(_));
                if landed {
                    self.saved_view = None;
                    if self.jobs.indexers.is_none() {
                        self.probe();
                    }
                    if let Some(warning) = self
                        .session
                        .outcome()
                        .as_ref()
                        .and_then(super::lines::search_warnings)
                    {
                        if keep {
                            self.notify(warning.to_string(), true, 5);
                        } else {
                            self.set_status(warning, StatusKind::PartialFailure);
                        }
                    }
                }
                self.derive(landed);
                self.controls.land(!self.rows.is_empty());
            }
            SearchUpdate::AirdatesLanded => {
                self.next_derive = None;
                self.derive(true);
            }
        }
        true
    }
    fn apply(&mut self, message: Message) -> bool {
        if self.exiting {
            return false;
        }
        self.chrome_dirty = true;
        match message {
            Message::Search(m) => {
                return self
                    .session
                    .handle(m)
                    .is_some_and(|u| self.search_update(u));
            }
            Message::Workflow(m) => {
                let effects = self.workflows.apply(m);
                self.effects(effects);
            }
            Message::Background(Update::Scan(generation, library, warnings)) => {
                match self.jobs.finish_scan(generation) {
                    ScanOutcome::Deferred => return false,
                    ScanOutcome::Apply => {
                        self.rows.library = Some(library);
                        self.rows.library_warnings = warnings;
                        self.derive(self.session.searching().is_some());
                    }
                    ScanOutcome::ApplyWithError(error) => {
                        self.rows.library = Some(library);
                        self.rows.library_warnings = warnings;
                        self.notify(error, true, 5);
                        self.derive(self.session.searching().is_some());
                    }
                }
            }
            Message::Background(Update::Probe(generation, result))
                if generation == self.jobs.probe_generation =>
            {
                match result {
                    Ok(indexers) => {
                        self.controls
                            .show_indexers(&indexers.rows, self.session.request());
                        self.jobs.probe_error = None;
                        self.jobs.indexers =
                            Some(indexers.rows.iter().filter(|i| i.enabled).count());
                        if indexers.skipped > 0 && self.session.on_splash() {
                            self.notify(invalid_rows_note("indexer", indexers.skipped), true, 5);
                        }
                    }
                    Err(error) => {
                        self.jobs.indexers = None;
                        self.jobs.probe_error = Some(error);
                        if self.session.on_splash() {
                            // The splash advertises "r retries": off the
                            // query field, unless the user is typing there.
                            self.controls.land(false);
                        }
                    }
                }
            }
            Message::Background(Update::HistoryWarning) => {
                self.warn_history(super::history::SAVE_WARNING)
            }
            _ => return false,
        }
        true
    }
    /// Wait for the next worker or UI deadline without polling. Both the
    /// fullscreen driver and TestBackend drivers advance the same foreground state.
    pub async fn update(&mut self) -> bool {
        let deadline = self.deadline();
        tokio::select! {
            msg=self.mailbox.recv()=>msg.is_some_and(|m|self.apply(m)),
            ()=async {match deadline {
                Some(due)=>tokio::time::sleep_until(due.into()).await,
                None=>pending::<()>().await,
            }}=>{self.tick(Instant::now()); true}
        }
    }
    fn effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Notify {
                    message,
                    warning,
                    seconds,
                } => self.notify(message, warning, seconds),
                Effect::GrabStarted => self.sync_spinner(),
                Effect::GrabProgressed => self.table = None,
                Effect::GrabFinished(batch) => {
                    let coverages: Vec<_> = batch
                        .rows()
                        .iter()
                        .zip(batch.outcomes())
                        .filter(|(_, outcome)| matches!(outcome, Some(Ok(()))))
                        .filter_map(|(row, _)| crate::library::release_coverage(&row.release.title))
                        .collect();
                    if !coverages.is_empty() {
                        self.workflows.mark_up_next_grabbed(&coverages);
                    }
                    let had_marks = self.rows.has_marks();
                    let picks = batch.picks();
                    self.rows.finish_picks(&picks);
                    if let Some(saved) = &mut self.saved_view {
                        saved.rows.finish_picks(&picks);
                    }
                    self.table = None;
                    self.set_status(
                        super::grabbing::grab_result_line(&batch),
                        StatusKind::GrabResult,
                    );
                    if had_marks && !self.rows.has_marks() {
                        self.notify("picks cleared", false, 2);
                    }
                    self.sync_spinner();
                }
                Effect::Exit => self.exiting = true,
                Effect::RunHistoryQuery(query) => self.submit_history(query),
                Effect::OpenEpisodeResults(outcome) => {
                    self.details = false;
                    self.rows.reset_view();
                    self.cursor = 0;
                    self.scroll.reset();
                    let warning = super::lines::search_warnings(&outcome);
                    self.session.show_cached(*outcome);
                    self.restored();
                    if let Some(warning) = warning {
                        self.set_status(warning, StatusKind::PartialFailure);
                    }
                    self.controls.focus_results(!self.rows.is_empty());
                }
            }
        }
    }
    pub fn exiting(&self) -> bool {
        self.exiting
    }
    pub fn exit_code(&self) -> u8 {
        self.workflows.exit_code()
    }
    pub fn report(&self, out: &mut dyn Write) -> io::Result<()> {
        for batch in self.workflows.grabs().reports() {
            for line in grab_report_lines(batch) {
                writeln!(out, "{line}")?;
            }
        }
        Ok(())
    }
}

impl App {
    /// The interface is done: stop the work only it wanted (searches and
    /// their TVmaze lookups, the indexer probe, Up Next), so none starts a
    /// request after it. A confirmed grab and the history writer go on.
    fn stop_interface_work(&mut self) {
        self.exiting = true;
        self.session.shutdown();
        self.workflows.shutdown();
        self.jobs.stop();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop_interface_work();
        // Silent: only `run` has a restored terminal to warn on.
        if let Some(writer) = self.writer.take() {
            let _ = writer.close();
        }
    }
}

/// Restore the terminal first. Even if input closes or drawing fails, an
/// already confirmed batch must finish and print its actual outcomes.
pub async fn run(mut app: App) -> io::Result<u8> {
    // A backend destructor can itself panic on a disconnected terminal.
    // Never re-enter the damaged UI; finish only its confirmed work, then
    // resume the same panic after teardown. No process-wide panic hook.
    let screen = std::panic::AssertUnwindSafe(screen::run(&mut app))
        .catch_unwind()
        .await;
    // The screen stops the interface's own work as it ends; an unwind
    // skips that. Only a confirmed batch is waited for below.
    app.stop_interface_work();
    if let Some(batch) = app.workflows.grabs().batch() {
        // No more foreground actions. The worker owns the batch outcomes and
        // posts Finished after marking it done; other queued UI facts can go.
        while !batch.done() {
            app.mailbox
                .recv()
                .await
                .ok_or_else(|| io::Error::other("grab worker disconnected"))?;
        }
    }
    let report = app.report(&mut io::stdout().lock());
    // The terminal is restored; say so if queued history may be lost.
    if let Some(writer) = app.writer.take()
        && !writer.close()
    {
        let _ = writeln!(io::stderr().lock(), "{}", super::history::FLUSH_WARNING);
    }
    match screen {
        Ok(result) => {
            result.and(report)?;
            Ok(app.exit_code())
        }
        Err(payload) => {
            let _ = writeln!(io::stderr().lock(), "error: fullscreen interface panicked");
            std::panic::resume_unwind(payload)
        }
    }
}
