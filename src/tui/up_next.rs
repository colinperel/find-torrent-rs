//! Library-wide schedule review; only a separate, explicit action searches
//! Prowlarr.
//!
//! Opening Up Next never contacts TVmaze: `r` checks dates one show at a
//! time (stopping at a rate limit), `a` or Enter searches ready episodes
//! one at a time through Up Next's own [`SearchController`], and Enter on a
//! searched show hands its cached result to the main screen. Completed rows
//! are kept for the session while the library, day and indexer stay the
//! same. Workers never touch rows: they post [`UpNextMsg`]s, and cancelling
//! drops the not-yet-started shows and every later reply.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::Arc;

use chrono::NaiveDate;
use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use tokio_util::sync::CancellationToken;

use crate::airdates::{AirdatesError, Episode, ShowSchedule, fetch_schedule};
use crate::client::ProwlarrClient;
use crate::formatting::terminal_text;
use crate::library::{EpisodeProgress, LibraryScan, episode_progress};
use crate::models::{Magnitude, category_ids};
use crate::titles::EpisodeTarget;
use crate::tui::dialogs::chrome::{
    Scroll, Sheet, SheetSpec, centered, default_width, draw_lines, draw_scrollbar, frame_box,
    percent,
};
use crate::tui::dialogs::{Mailbox, WorkflowMsg};
use crate::tui::presentation::{BOLD, wrap_text};
use crate::tui::search::{Post, SearchController, SearchMessage, SearchUpdate, Spawn};
use crate::tui::state::{SearchOutcome, SearchRequest};

const HINTS: &str = "r Check dates · a Search all ready · Enter Search/open · i Dates · Esc Back";
const HIGHLIGHT: Style = Style::new()
    .fg(Color::Magenta)
    .add_modifier(Modifier::BOLD.union(Modifier::REVERSED));

/// `S01E04`.
pub fn episode_label(Episode(season, number): &Episode) -> String {
    format!("S{:0>2}E{:0>2}", season.to_string(), number.to_string())
}

/// One library series and what Up Next learned about it this session.
pub struct ShowRow {
    pub name: String,
    pub tokens: Vec<String>,
    pub note: String,
    pub schedule: Option<ShowSchedule>,
    pub progress: Option<EpisodeProgress>,
    pub outcome: Option<SearchOutcome>,
    pub lookup_complete: bool,
}

impl ShowRow {
    fn new(name: &str, tokens: &[String]) -> Self {
        Self {
            name: name.to_owned(),
            tokens: tokens.to_vec(),
            note: "not checked".to_owned(),
            schedule: None,
            progress: None,
            outcome: None,
            lookup_complete: false,
        }
    }

    /// The next aired episode after the owned frontier of a running show.
    pub fn target(&self) -> Option<&Episode> {
        self.progress.as_ref()?.ready.as_ref()
    }

    pub fn describe(&self) -> Line<'static> {
        let mut text = Line::from(Span::styled(terminal_text(&self.name), BOLD));
        text.push_span(format!(" · {}", terminal_text(&self.note)));
        if let Some(progress) = &self.progress {
            let gaps = &progress.backlog;
            if !gaps.is_empty() {
                let shown: Vec<_> = gaps.iter().take(3).map(episode_label).collect();
                text.push_span(format!(" · older gaps: {}", shown.join(", ")));
                if gaps.len() > 3 {
                    text.push_span(format!(" (+{})", gaps.len() - 3));
                }
            }
            if let Some((day, episode)) = progress.future() {
                text.push_span(format!(" · upcoming {} {day}", episode_label(episode)));
            }
        }
        text
    }

    /// The schedule dialog's text: the note, older gaps and upcoming dates.
    fn details(&self) -> Vec<String> {
        let mut body = vec![terminal_text(&self.note)];
        if let Some(progress) = &self.progress {
            let gaps: Vec<_> = progress.backlog.iter().map(episode_label).collect();
            body.extend(["".into(), "Older gaps".into()]);
            body.push(if gaps.is_empty() {
                "none".into()
            } else {
                gaps.join(", ")
            });
            body.extend(["".into(), "Upcoming".into()]);
            if progress.upcoming.is_empty() {
                body.push("no dates announced".into());
            }
            for (day, episode) in &progress.upcoming {
                body.push(format!("{}  {day}", episode_label(episode)));
            }
        }
        body
    }
}

/// The session's Up Next rows for one library snapshot, day and indexer.
pub struct UpNextLibrary {
    library: Arc<LibraryScan>,
    today: NaiveDate,
    indexer: Option<String>,
    pub rows: Vec<ShowRow>,
    pub cursor: usize,
}

impl UpNextLibrary {
    /// `None` when the library has no readable TV series.
    pub fn new(
        library: Arc<LibraryScan>,
        today: NaiveDate,
        indexer: Option<String>,
    ) -> Option<Self> {
        let index = library.episodes()?;
        // Series folders in name order, as scanned.
        let mut series: Vec<_> = index.series().iter().collect();
        series.sort_by(|a, b| a.1.name().cmp(b.1.name()));
        let rows: Vec<ShowRow> = series
            .into_iter()
            .map(|(tokens, show)| {
                let mut row = ShowRow::new(show.name(), tokens);
                if show.is_incomplete() {
                    row.note = "ambiguous folders or incomplete scan".into();
                } else if show.episodes().is_empty() {
                    row.note = "no indexed regular episodes".into();
                }
                row
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        Some(Self {
            library,
            today,
            indexer,
            rows,
            cursor: 0,
        })
    }

    /// Reusable for this snapshot, day and indexer.
    fn matches(&self, library: &Arc<LibraryScan>, today: NaiveDate, indexer: Option<&str>) -> bool {
        Arc::ptr_eq(&self.library, library)
            && self.today == today
            && self.indexer.as_deref() == indexer
    }

    fn checkable(&self, row: &ShowRow) -> bool {
        let series = self
            .library
            .episodes()
            .and_then(|index| index.series().get(&row.tokens));
        !row.lookup_complete
            && series.is_some_and(|s| !s.is_incomplete() && !s.episodes().is_empty())
    }

    fn progress(&self, row: &ShowRow, schedule: &ShowSchedule) -> Option<EpisodeProgress> {
        let series = self.library.episodes()?.series().get(&row.tokens)?;
        Some(episode_progress(schedule, series.episodes(), self.today))
    }
}

/// A worker → foreground message for Up Next.
pub enum UpNextMsg {
    /// From the ready-queue search of the Up Next dialog `screen`.
    Search { screen: u64, message: SearchMessage },
    /// One show's schedule lookup in check run `check`.
    Checked {
        check: u64,
        row: usize,
        result: Result<Option<ShowSchedule>, AirdatesError>,
        n: usize,
        total: usize,
    },
    /// Check run `check` ended with `message`.
    CheckedAll { check: u64, message: &'static str },
    /// Check run `check`'s worker panicked; resumed on the foreground
    /// while that run is still the open dialog's current check.
    Panicked {
        check: u64,
        panic: Box<dyn Any + Send>,
    },
}

impl std::fmt::Debug for UpNextMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Search { screen, message } => f
                .debug_struct("Search")
                .field("screen", screen)
                .field("message", message)
                .finish(),
            Self::Checked {
                check,
                row,
                n,
                total,
                ..
            } => f
                .debug_struct("Checked")
                .field("check", check)
                .field("row", row)
                .field("n", n)
                .field("total", total)
                .finish_non_exhaustive(),
            Self::CheckedAll { check, message } => f
                .debug_struct("CheckedAll")
                .field("check", check)
                .field("message", message)
                .finish(),
            Self::Panicked { check, .. } => f
                .debug_struct("Panicked")
                .field("check", check)
                .finish_non_exhaustive(),
        }
    }
}

struct Check {
    id: u64,
    cancel: CancellationToken,
}

/// The Up Next dialog: one schedule check or one episode search at a time.
pub struct UpNext {
    screen: u64,
    library: UpNextLibrary,
    status: String,
    checking: Option<Check>,
    queue: VecDeque<usize>,
    current: Option<usize>,
    search: SearchController,
    highlighted: usize,
    offset: usize,
}

/// What a key did to Up Next.
pub(crate) enum UpNextReply {
    Stay,
    /// Esc with nothing running: close.
    Close,
    /// Enter on a searched show: close and show its cached result.
    Open(Box<SearchOutcome>),
    /// `i`: the highlighted show's dates.
    Details(ScheduleDetails),
}

/// Up Next's dependencies and session cache, owned by the workflows.
pub(crate) struct UpNextHost {
    cache: Option<UpNextLibrary>,
    client: ProwlarrClient,
    limit: Magnitude,
    tvmaze_url: Option<String>,
    spawn: Spawn,
    post: Mailbox,
    next_screen: u64,
    next_check: u64,
    shut_down: bool,
}

impl UpNextHost {
    pub(crate) fn new(
        client: ProwlarrClient,
        limit: Magnitude,
        tvmaze_url: Option<String>,
        spawn: Spawn,
        post: Mailbox,
    ) -> Self {
        Self {
            cache: None,
            client,
            limit,
            tvmaze_url,
            spawn,
            post,
            next_screen: 0,
            next_check: 0,
            shut_down: false,
        }
    }

    /// Open the dialog, or say why it cannot open. Never contacts TVmaze.
    pub(crate) fn open(
        &mut self,
        library: Option<&Arc<LibraryScan>>,
        rescanning: bool,
        today: NaiveDate,
        indexer: Option<&str>,
    ) -> Result<UpNext, &'static str> {
        if self.tvmaze_url.is_none() {
            return Err("Up Next needs air dates; TVmaze is disabled.");
        }
        let library = match library {
            Some(library) if !rescanning => library,
            _ => return Err("Library scan in progress; try Up Next when it finishes."),
        };
        let cached = self
            .cache
            .take()
            .filter(|cached| cached.matches(library, today, indexer));
        let library = match cached {
            Some(cached) => cached,
            None => UpNextLibrary::new(library.clone(), today, indexer.map(str::to_owned))
                .ok_or("Up Next needs a readable TV library with series folders.")?,
        };
        self.next_screen += 1;
        let screen = self.next_screen;
        let post = self.post.clone();
        let search_post: Post = Arc::new(move |message| {
            post(WorkflowMsg::UpNext(UpNextMsg::Search { screen, message }))
        });
        let categories = category_ids("tv").ok();
        let initial = SearchRequest::new("", false, library.indexer.clone(), categories);
        let search = SearchController::new(
            self.client.clone(),
            self.limit.clone(),
            initial,
            self.spawn.clone(),
            search_post,
            None,
        );
        let highlighted = library.cursor.min(library.rows.len() - 1);
        Ok(UpNext {
            screen,
            library,
            status: "r checks library series names with TVmaze; no downloads.".into(),
            checking: None,
            queue: VecDeque::new(),
            current: None,
            search,
            highlighted,
            offset: 0,
        })
    }

    /// The dialog closed: stop its work and keep its rows for next time.
    pub(crate) fn closed(&mut self, mut up_next: UpNext) {
        if let Some(check) = up_next.checking.take() {
            check.cancel.cancel();
        }
        up_next.queue.clear();
        up_next.search.shutdown();
        self.cache = Some(up_next.library);
    }

    pub(crate) fn shutdown(&mut self) {
        self.shut_down = true;
    }

    /// Apply a worker message to the open dialog, if it is still the one
    /// the message belongs to.
    pub(crate) fn apply(&mut self, up_next: Option<&mut UpNext>, msg: UpNextMsg) {
        match msg {
            UpNextMsg::Panicked { check, panic } => {
                // A cancelled or replaced check's panic is as stale as its
                // replies; the current one's is a bug and surfaces.
                let current =
                    up_next.is_some_and(|u| u.checking.as_ref().is_some_and(|c| c.id == check));
                if current && !self.shut_down {
                    std::panic::resume_unwind(panic);
                }
            }
            UpNextMsg::Search { screen, message } => {
                if let Some(up_next) = up_next.filter(|u| u.screen == screen) {
                    up_next.search_message(message);
                }
            }
            UpNextMsg::Checked {
                check,
                row,
                result,
                n,
                total,
            } => {
                if let Some(up_next) =
                    up_next.filter(|u| u.checking.as_ref().is_some_and(|c| c.id == check))
                {
                    up_next.checked(row, result, n, total);
                }
            }
            UpNextMsg::CheckedAll { check, message } => {
                if let Some(up_next) =
                    up_next.filter(|u| u.checking.as_ref().is_some_and(|c| c.id == check))
                {
                    up_next.checking = None;
                    let ready = up_next
                        .library
                        .rows
                        .iter()
                        .filter(|row| row.target().is_some())
                        .count();
                    up_next.status = format!("{message} · {ready} ready");
                }
            }
        }
    }

    pub(crate) fn key(&mut self, up_next: &mut UpNext, code: KeyCode, screen: Rect) -> UpNextReply {
        match code {
            KeyCode::Char('r') => self.check(up_next),
            KeyCode::Char('i') => {
                if let Some(row) = up_next.library.rows.get(up_next.highlighted) {
                    return UpNextReply::Details(ScheduleDetails::new(row));
                }
            }
            KeyCode::Char('a') => up_next.all_ready(),
            KeyCode::Esc => return up_next.back(),
            KeyCode::Enter => return up_next.select(up_next.highlighted),
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => up_next.move_highlight(code, screen),
            _ => {}
        }
        UpNextReply::Stay
    }

    fn check(&mut self, up_next: &mut UpNext) {
        if up_next.checking.is_some() || up_next.current.is_some() {
            return;
        }
        let Some(url) = self.tvmaze_url.clone() else {
            return;
        };
        let library = &up_next.library;
        let unchecked: Vec<(usize, String)> = library
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| library.checkable(row))
            .map(|(i, row)| (i, row.name.clone()))
            .collect();
        if unchecked.is_empty() {
            up_next.status =
                "No unchecked series. L on the main screen rescans the library.".into();
            return;
        }
        self.next_check += 1;
        let check = Check {
            id: self.next_check,
            cancel: CancellationToken::new(),
        };
        up_next.status = format!("Checking dates for {} shows · Esc cancels", unchecked.len());
        let (id, cancel, post) = (check.id, check.cancel.clone(), self.post.clone());
        up_next.checking = Some(check);
        let panicked = self.post.clone();
        (self.spawn)(Box::pin(async move {
            let work = tokio::spawn(check_worker(url, unchecked, id, cancel, post));
            if let Err(error) = work.await
                && error.is_panic()
            {
                panicked(WorkflowMsg::UpNext(UpNextMsg::Panicked {
                    check: id,
                    panic: error.into_panic(),
                }));
            }
        }));
    }
}

/// Look up each show in turn; a rate limit ends the run early.
async fn check_worker(
    url: String,
    rows: Vec<(usize, String)>,
    check: u64,
    cancel: CancellationToken,
    post: Mailbox,
) {
    let total = rows.len();
    let send = |msg| post(WorkflowMsg::UpNext(msg));
    for (n, (row, name)) in rows.into_iter().enumerate() {
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            result = fetch_schedule(&url, &name, true) => result,
        };
        if matches!(result, Err(AirdatesError::RateLimited)) {
            send(UpNextMsg::CheckedAll {
                check,
                message: "TVmaze rate limit · r resumes unchecked shows later",
            });
            return;
        }
        send(UpNextMsg::Checked {
            check,
            row,
            result,
            n: n + 1,
            total,
        });
    }
    if !cancel.is_cancelled() {
        send(UpNextMsg::CheckedAll {
            check,
            message: "Schedule check complete",
        });
    }
}

impl UpNext {
    pub fn library(&self) -> &UpNextLibrary {
        &self.library
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn highlighted(&self) -> usize {
        self.highlighted
    }

    fn busy(&self) -> bool {
        self.checking.is_some() || self.current.is_some()
    }

    fn checked(
        &mut self,
        index: usize,
        result: Result<Option<ShowSchedule>, AirdatesError>,
        n: usize,
        total: usize,
    ) {
        let (schedule, mut note, complete) = match result {
            Ok(schedule) => (schedule, "no unique matching series".to_owned(), true),
            Err(error) => (None, error.to_string(), false),
        };
        let progress = schedule
            .as_ref()
            .and_then(|s| self.library.progress(&self.library.rows[index], s));
        let row = &mut self.library.rows[index];
        row.schedule = schedule;
        row.lookup_complete = complete;
        if let (Some(schedule), Some(progress)) = (&row.schedule, progress) {
            note = if let Some(target) = &progress.ready {
                format!("ready {}", episode_label(target))
            } else if schedule.status() != Some("Running") {
                schedule
                    .status()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("running status unknown")
                    .to_owned()
            } else if progress.dates_incomplete {
                "no known next aired episode · dates incomplete".to_owned()
            } else if !progress.backlog.is_empty() {
                "no new aired episodes".to_owned()
            } else if progress.future().is_some() {
                "caught up".to_owned()
            } else {
                "caught up · no date announced".to_owned()
            };
            row.progress = Some(progress);
        }
        row.note = note;
        self.status = format!("Checked {n}/{total} · Esc cancels");
    }

    fn all_ready(&mut self) {
        if self.busy() {
            return;
        }
        let ready = self
            .library
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.target().is_some() && row.outcome.is_none())
            .map(|(i, _)| i);
        self.queue.extend(ready);
        if self.queue.is_empty() {
            self.status =
                "No unsearched ready episodes · r checks dates · Enter opens results".into();
            return;
        }
        self.start_next();
    }

    fn select(&mut self, index: usize) -> UpNextReply {
        if self.busy() {
            return UpNextReply::Stay;
        }
        let Some(row) = self.library.rows.get(index) else {
            return UpNextReply::Stay;
        };
        self.library.cursor = index;
        if let Some(outcome) = &row.outcome {
            return UpNextReply::Open(Box::new(outcome.clone()));
        }
        if row.target().is_some() {
            self.queue.push_back(index);
            self.start_next();
        } else {
            self.status = terminal_text(&row.note);
        }
        UpNextReply::Stay
    }

    fn start_next(&mut self) {
        while let Some(index) = self.queue.pop_front() {
            let row = &mut self.library.rows[index];
            let Some(target) = row.target().cloned() else {
                continue;
            };
            let label = episode_label(&target);
            let Episode(season, number) = &target;
            let (Ok(season), Ok(episode)) = (
                u32::try_from(season.as_biguint()),
                u32::try_from(number.as_biguint()),
            ) else {
                // No release title can name an episode this far out.
                row.note = format!("{label} · 0 exact listings");
                continue;
            };
            self.current = Some(index);
            let request = SearchRequest {
                query: format!("{} {label}", row.name),
                episode_target: Some(EpisodeTarget {
                    series: row.tokens.clone(),
                    season,
                    episode,
                }),
                ..self.search.request().clone()
            };
            self.search.start(request);
            self.progressed();
            return;
        }
        self.current = None;
        self.status = "Search complete · Enter opens a show's results".into();
    }

    fn progressed(&mut self) {
        let Some(state) = self.search.searching() else {
            return;
        };
        let progress = match state.targets() {
            Some(targets) if targets > 0 => format!("{}/{targets} indexers", state.answered()),
            _ => "finding indexers".to_owned(),
        };
        self.status = format!(
            "{} · {progress} · {} queued · Esc cancels",
            terminal_text(&state.request.query),
            self.queue.len()
        );
    }

    fn search_message(&mut self, message: SearchMessage) {
        match self.search.handle(message) {
            Some(SearchUpdate::Progressed) => self.progressed(),
            Some(SearchUpdate::Landed { .. }) => {
                let Some(index) = self.current else { return };
                let row = &mut self.library.rows[index];
                let label = row.target().map(episode_label).unwrap_or_default();
                if let Some(outcome) = self.search.outcome() {
                    let outcome =
                        outcome.with_schedule(row.schedule.clone(), outcome.airdates_failed);
                    row.note = format!("{label} · {} exact listings", outcome.len());
                    if !outcome.failures.is_empty() {
                        row.note += &format!(" · {} indexer(s) failed", outcome.failures.len());
                    }
                    row.outcome = Some(outcome);
                }
                self.start_next();
            }
            Some(SearchUpdate::Failed { .. }) => {
                let Some(index) = self.current else { return };
                let error = self
                    .search
                    .failed()
                    .map(|f| f.error.clone())
                    .unwrap_or_default();
                let row = &mut self.library.rows[index];
                let label = row.target().map(episode_label).unwrap_or_default();
                row.note = format!("{label} · {error}");
                self.start_next();
            }
            Some(SearchUpdate::AirdatesLanded) | None => {}
        }
    }

    fn back(&mut self) -> UpNextReply {
        if let Some(check) = self.checking.take() {
            check.cancel.cancel();
            self.status = "Schedule check cancelled · r resumes".into();
        } else if self.current.is_some() {
            self.queue.clear();
            self.search.cancel();
            self.current = None;
            self.status = "Search cancelled · completed results kept".into();
        } else {
            self.library.cursor = self.highlighted;
            return UpNextReply::Close;
        }
        UpNextReply::Stay
    }

    // ── drawing ─────────────────────────────────────────────────────

    fn layout(&self, screen: Rect) -> UpNextLayout {
        let width = percent(screen.width, 96).min(96);
        let height = percent(screen.height, 90);
        let rect = centered(screen, width, height);
        let content = Rect {
            x: rect.x + 2,
            y: rect.y + 1,
            width: rect.width.saturating_sub(4),
            height: rect.height.saturating_sub(2),
        };
        let cells = usize::from(content.width);
        let status = wrap_text(&Line::raw(terminal_text(&self.status)), cells);
        let hints = wrap_text(&Line::raw(HINTS), cells);
        let list_rows = usize::from(content.height).saturating_sub(1 + status.len() + hints.len());
        let wrap = |w: usize| -> Vec<Vec<Line<'static>>> {
            self.library
                .rows
                .iter()
                .map(|row| wrap_text(&row.describe(), w.max(1)))
                .collect()
        };
        let mut options = wrap(cells);
        if options.iter().map(Vec::len).sum::<usize>() > list_rows {
            options = wrap(cells.saturating_sub(1));
        }
        UpNextLayout {
            rect,
            content,
            status,
            hints,
            list_rows,
            options,
        }
    }

    fn move_highlight(&mut self, code: KeyCode, screen: Rect) {
        let last = self.library.rows.len().saturating_sub(1);
        let page = self.layout(screen).list_rows.max(1);
        self.highlighted = match code {
            KeyCode::Up => self.highlighted.saturating_sub(1),
            KeyCode::Down => (self.highlighted + 1).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            KeyCode::PageUp => self.highlighted.saturating_sub(page),
            KeyCode::PageDown => (self.highlighted + page).min(last),
            _ => self.highlighted,
        };
    }

    pub(crate) fn draw(&mut self, buf: &mut Buffer, screen: Rect) {
        let layout = self.layout(screen);
        frame_box(buf, layout.rect);
        let area = layout.content;
        let mut y = area.y;
        let mut band = |lines: &[Line<'_>], y: &mut u16| {
            let rows = Rect {
                y: *y,
                height: lines.len() as u16,
                ..area
            }
            .intersection(area);
            draw_lines(buf, rows, lines, 0);
            *y += lines.len() as u16;
        };
        band(&[Line::styled("Up Next", BOLD)], &mut y);
        band(&layout.status, &mut y);
        let list = Rect {
            y,
            height: layout.list_rows as u16,
            ..area
        }
        .intersection(area);
        let rows: Vec<(usize, &Line<'static>)> = layout
            .options
            .iter()
            .enumerate()
            .flat_map(|(i, lines)| lines.iter().map(move |line| (i, line)))
            .collect();
        let first = rows
            .iter()
            .position(|(i, _)| *i == self.highlighted)
            .unwrap_or(0);
        let last = rows
            .iter()
            .rposition(|(i, _)| *i == self.highlighted)
            .unwrap_or(first);
        if first < self.offset {
            self.offset = first;
        } else if last >= self.offset + layout.list_rows {
            self.offset = last + 1 - layout.list_rows.max(1);
        }
        self.offset = self.offset.min(rows.len().saturating_sub(layout.list_rows));
        let scrolls = rows.len() > layout.list_rows;
        let text_width = list.width.saturating_sub(u16::from(scrolls));
        for (row, (i, line)) in rows
            .iter()
            .skip(self.offset)
            .take(layout.list_rows)
            .enumerate()
        {
            let at = Rect {
                x: list.x,
                y: list.y + row as u16,
                width: text_width,
                height: 1,
            };
            if *i == self.highlighted {
                buf.set_style(at, HIGHLIGHT);
                let mut line = (*line).clone();
                for span in &mut line.spans {
                    span.style = span.style.patch(HIGHLIGHT);
                }
                buf.set_line(at.x, at.y, &line, at.width);
            } else {
                buf.set_line(at.x, at.y, line, at.width);
            }
        }
        draw_scrollbar(
            buf,
            list.right().saturating_sub(1),
            list.y,
            layout.list_rows,
            rows.len(),
            self.offset,
        );
        let y = list.y + layout.list_rows as u16;
        let hints = Rect {
            y,
            height: layout.hints.len() as u16,
            ..area
        }
        .intersection(area);
        draw_lines(buf, hints, &layout.hints, 0);
    }
}

struct UpNextLayout {
    rect: Rect,
    content: Rect,
    status: Vec<Line<'static>>,
    hints: Vec<Line<'static>>,
    list_rows: usize,
    options: Vec<Vec<Line<'static>>>,
}

/// One show's older gaps and upcoming dates. Esc or Enter goes back.
pub struct ScheduleDetails {
    name: String,
    body: Vec<String>,
    scroll: Scroll,
}

impl ScheduleDetails {
    fn new(row: &ShowRow) -> Self {
        Self {
            name: row.name.clone(),
            body: row.details(),
            scroll: Scroll::default(),
        }
    }

    pub fn title(&self) -> String {
        format!("{} · Esc back", terminal_text(&self.name))
    }

    fn sheet(&self, screen: Rect) -> Sheet {
        let spec = SheetSpec {
            width: default_width(screen.width),
            pad: (1, 1),
            gutter: false,
            title: Vec::new(),
            body_cap: percent(screen.height, 60),
            footer: Vec::new(),
        };
        // One title row: a long name is cut, as in the oracle.
        let title = wrap_text(&Line::styled(self.title(), BOLD), spec.content_width());
        let title = title.into_iter().take(1).collect();
        SheetSpec { title, ..spec }.layout(screen, |w| {
            let mut lines = vec![Line::default()];
            for text in &self.body {
                if text.is_empty() {
                    lines.push(Line::default());
                } else {
                    lines.extend(wrap_text(&Line::raw(text.clone()), w));
                }
            }
            lines
        })
    }

    /// `true` when the key closes the dialog.
    pub(crate) fn key(&mut self, code: KeyCode, screen: Rect) -> bool {
        if matches!(code, KeyCode::Esc | KeyCode::Enter) {
            return true;
        }
        let sheet = self.sheet(screen);
        self.scroll.key(code, sheet.body_rows(), sheet.body_len());
        false
    }

    pub(crate) fn draw(&mut self, buf: &mut Buffer, screen: Rect) {
        let sheet = self.sheet(screen);
        sheet.draw(buf, &mut self.scroll);
    }

    /// The body text lines, unwrapped.
    pub fn text(&self) -> &[String] {
        &self.body
    }
}

#[cfg(test)]
#[path = "up_next/tests.rs"]
mod tests;
