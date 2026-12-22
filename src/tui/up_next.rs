//! Library-wide schedule review; only a separate, explicit action searches
//! Prowlarr.
//!
//! Opening Up Next never contacts TVmaze (though fresh entries from the local
//! disk cache under `XDG_STATE_HOME` load in the background): `r` checks
//! unchecked dates one show at a time (waiting and retrying on TVmaze rate
//! limits), `R` forces a fresh TVmaze refresh, `a` or Enter searches ready
//! shows one at a time through Up Next's own search queue, and Enter
//! on a searched show hands its cached result to the main screen. Completed
//! rows are kept for the session while the library, day and indexer stay the
//! same. Workers never mutate live rows: they post [`UpNextMsg`]s, and cancelling
//! drops the not-yet-started shows and every later reply.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use time::Date;

use crate::airdates::{AirdatesError, Episode, ShowSchedule};
use crate::client::ProwlarrClient;
use crate::formatting::{
    format_episode_ranges, format_ready_summary, measure_cells, terminal_text,
};
use crate::library::up_next::{
    CaughtUp, Ineligible, Issue, Submissions, UpNextGroup, UpNextShow, UpNextStanding,
};
use crate::library::{LibraryScan, ReleaseCoverage, Series, UpNextSearchPlan};
use crate::models::Magnitude;
use crate::tui::dialogs::Mailbox;
use crate::tui::dialogs::chrome::{
    Scroll, Sheet, SheetSpec, centered, default_width, draw_lines, frame_box, percent, wrap_content,
};
use crate::tui::dialogs::options::OptionList;
use crate::tui::footer::BACK_KEYS;
use crate::tui::presentation::{
    ACCENT, BOLD, GRABBED_GLYPH, MUTED, SUCCESS, WARNING, key_hints, wrap_text,
};
use crate::tui::search::{SearchMessage, Spawn};
use crate::tui::state::SearchOutcome;

mod checks;
mod queue;
use checks::{CheckState, Checks};
use queue::{QueueUpdate, SearchQueue};

const HIGHLIGHT: Style = Style::new()
    .fg(Color::Magenta)
    .add_modifier(Modifier::BOLD.union(Modifier::REVERSED));

/// `S01E04`.
pub fn episode_label(Episode(season, number): &Episode) -> String {
    format!("S{:0>2}E{:0>2}", season.to_string(), number.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Unchecked,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayItem {
    Show(usize),
    Heading {
        section: Section,
        count: usize,
        expanded: bool,
    },
}

/// One library series and what Up Next learned about it this session.
pub struct ShowRow {
    pub name: String,
    pub tokens: Vec<String>,
    /// Display text from the latest lookup, grab or search event.
    pub note: String,
    show: UpNextShow,
    pub outcome: Option<SearchOutcome>,
    pub lookup_complete: bool,
}

impl ShowRow {
    fn new(name: &str, tokens: &[String], show: UpNextShow) -> Self {
        let mut row = Self {
            name: name.to_owned(),
            tokens: tokens.to_vec(),
            note: String::new(),
            show,
            outcome: None,
            lookup_complete: false,
        };
        row.refresh_note();
        row
    }

    /// Describe the show's standing; a failed lookup keeps its error text.
    fn refresh_note(&mut self) {
        let schedule = self.show.schedule();
        self.note = match self.show.standing() {
            UpNextStanding::Ready => {
                format_ready_summary(&self.show.outstanding()).unwrap_or_default()
            }
            UpNextStanding::Submitted => {
                let summary = format_episode_ranges(&self.show.submitted()).join(", ");
                format!("submitted {summary}")
            }
            UpNextStanding::Ended => schedule
                .and_then(ShowSchedule::status)
                .filter(|s| !s.is_empty())
                .unwrap_or("running status unknown")
                .to_owned(),
            UpNextStanding::CaughtUp(CaughtUp::OlderGaps) => "no new aired episodes".to_owned(),
            UpNextStanding::CaughtUp(CaughtUp::NextAnnounced) => "caught up".to_owned(),
            UpNextStanding::CaughtUp(CaughtUp::NoDateAnnounced) => {
                "caught up · no date announced".to_owned()
            }
            UpNextStanding::NotChecked => "not checked".to_owned(),
            UpNextStanding::Issue(issue) => match issue {
                Issue::Ineligible(Ineligible::IncompleteScan) => {
                    "ambiguous folders or incomplete scan".to_owned()
                }
                Issue::Ineligible(Ineligible::NoEpisodes) => {
                    "no indexed regular episodes".to_owned()
                }
                Issue::Unmatched => "no unique matching series".to_owned(),
                Issue::StatusUnknown => "running status unknown".to_owned(),
                Issue::DatesIncomplete => {
                    "no known next aired episode · dates incomplete".to_owned()
                }
                Issue::LookupFailed => return,
            },
        };
    }

    fn is_grabbed(&self) -> bool {
        self.show.standing() == UpNextStanding::Submitted
    }

    fn is_ready(&self) -> bool {
        self.outcome.is_none() && self.show.target().is_some()
    }

    fn is_searched(&self) -> bool {
        self.outcome.is_some() && self.show.target().is_some()
    }

    fn is_ungrabbed_actionable(&self) -> bool {
        self.is_ready() || self.is_searched()
    }

    fn section(&self) -> Option<Section> {
        match self.show.standing() {
            UpNextStanding::Ready | UpNextStanding::Submitted => None,
            UpNextStanding::NotChecked => Some(Section::Unchecked),
            _ => Some(Section::Other),
        }
    }

    fn apply_submissions(&mut self, submissions: &Submissions) {
        if !self.show.apply_submissions(&self.tokens, submissions) {
            return;
        }
        if self.show.target().is_some() {
            // Outstanding ready episodes remain: clear any stale search outcome
            // so `a` and `Enter` target the remaining episodes.
            self.outcome = None;
        }
        if self.outcome.is_none() {
            self.refresh_note();
        }
    }

    /// A lookup answered; the previous search outcome no longer applies.
    fn looked_up(&mut self) {
        self.lookup_complete = true;
        // Clear any prior search outcome so `note` and `outcome` never diverge
        // across an explicit `R` refresh.
        self.outcome = None;
        self.refresh_note();
    }

    fn describe(&self, searching: Option<&str>, name_width: usize) -> Line<'static> {
        let name = terminal_text(&self.name);
        let mut text = Line::default();
        let (badge, style) = if searching.is_some() {
            ("SEARCHING", ACCENT)
        } else if self.is_ready() {
            ("READY", SUCCESS)
        } else if self.is_grabbed() {
            (GRABBED_GLYPH, SUCCESS)
        } else if self.is_searched() {
            ("SEARCHED", ACCENT)
        } else if self.section() == Some(Section::Unchecked) {
            return Line::styled(format!("  {name}"), MUTED);
        } else if self.show.standing().group() == UpNextGroup::Issue {
            (" ", WARNING)
        } else {
            (" ", MUTED)
        };
        text.push_span(Span::styled(format!("{badge} "), style.patch(BOLD)));
        let pad = name_width.saturating_sub(measure_cells(name.chars()));
        text.push_span(Span::styled(name, BOLD));
        text.push_span(Span::styled(format!("{} · ", " ".repeat(pad)), MUTED));
        if self.is_grabbed() {
            text.push_span(Span::styled("grabbed · ", SUCCESS));
        }
        text.push_span(Span::styled(
            terminal_text(searching.unwrap_or(&self.note)),
            style,
        ));
        let submitted = self.show.submitted();
        if !submitted.is_empty() && !self.is_grabbed() {
            let summary = format_episode_ranges(&submitted).join(", ");
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled(format!("submitted {summary}"), MUTED));
        }
        if let Some(progress) = self.show.progress() {
            let gaps = &progress.backlog;
            if !gaps.is_empty() {
                let label = if gaps.len() == 1 { "gap" } else { "gaps" };
                text.push_span(Span::styled(
                    format!(" · {} older {label}", gaps.len()),
                    MUTED,
                ));
            }
            if let Some((day, episode)) = progress.future() {
                text.push_span(Span::styled(
                    format!(" · upcoming {} {day}", episode_label(episode)),
                    MUTED,
                ));
            }
        }
        text
    }

    /// The schedule dialog's text: the note, ready episodes, older gaps and upcoming dates.
    fn details(&self) -> Vec<String> {
        let mut body = vec![terminal_text(&self.note)];
        if let Some(progress) = self.show.progress() {
            let outstanding = self.show.outstanding();
            if !outstanding.is_empty() {
                let ready = format_episode_ranges(&outstanding).join(", ");
                body.extend(["".into(), "Ready (aired since last owned)".into()]);
                let mut line = ready;
                if matches!(
                    self.show.search_plan(),
                    Some(UpNextSearchPlan::Season { .. })
                ) {
                    line.push_str(" (searches season for packs & episodes)");
                }
                body.push(line);
            }
            let submitted = self.show.submitted();
            if !submitted.is_empty() {
                body.extend(["".into(), "Submitted (this session)".into()]);
                body.push(format_episode_ranges(&submitted).join(", "));
            }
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
    today: Date,
    indexer: Option<String>,
    pub rows: Vec<ShowRow>,
    pub cursor: usize,
    selected_tokens: Option<Vec<String>>,
    /// Sections auto-expand until actionable shows exist, unless the user
    /// toggles them or we keep a highlighted show visible across a refresh.
    unchecked_expanded: Option<bool>,
    other_expanded: Option<bool>,
    checked_any: bool,
}

impl UpNextLibrary {
    /// `None` when the library has no readable TV series.
    pub fn new(library: Arc<LibraryScan>, today: Date, indexer: Option<String>) -> Option<Self> {
        let index = library.episodes()?;
        // Series folders in name order, as scanned.
        let mut series: Vec<_> = index.series().iter().collect();
        series.sort_by(|a, b| a.1.name().cmp(b.1.name()));
        let rows: Vec<ShowRow> = series
            .into_iter()
            .map(|(tokens, show)| ShowRow::new(show.name(), tokens, UpNextShow::new(show)))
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
            selected_tokens: None,
            unchecked_expanded: None,
            other_expanded: None,
            checked_any: false,
        })
    }

    /// Reusable for this snapshot, day and indexer.
    fn matches(&self, library: &Arc<LibraryScan>, today: Date, indexer: Option<&str>) -> bool {
        Arc::ptr_eq(&self.library, library)
            && self.today == today
            && self.indexer.as_deref() == indexer
    }

    fn checkable(&self, row: &ShowRow) -> bool {
        !row.lookup_complete && row.show.is_eligible()
    }

    /// Apply a schedule lookup answer (`None`: no unique match) to row `index`.
    fn record_schedule(&mut self, index: usize, schedule: Option<ShowSchedule>) {
        let series = self
            .library
            .episodes()
            .and_then(|episodes| episodes.series().get(&self.rows[index].tokens));
        let empty = BTreeSet::new();
        let owned = series.map_or(&empty, Series::episodes);
        let row = &mut self.rows[index];
        row.show
            .record_schedule(schedule.filter(|_| series.is_some()), owned, self.today);
        row.looked_up();
    }

    /// Count of checked shows that still have ungrabbed ready episodes.
    fn ready_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.show.target().is_some())
            .count()
    }

    fn apply_submissions(&mut self, submissions: &Submissions) {
        for row in &mut self.rows {
            row.apply_submissions(submissions);
        }
    }

    fn expansion(&mut self, section: Section) -> &mut Option<bool> {
        match section {
            Section::Unchecked => &mut self.unchecked_expanded,
            Section::Other => &mut self.other_expanded,
        }
    }

    fn display_items(&self) -> Vec<DisplayItem> {
        let mut ready = Vec::new();
        let mut searched = Vec::new();
        let mut grabbed = Vec::new();
        let mut unchecked = Vec::new();
        let mut other = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            if row.is_ready() {
                ready.push(i);
            } else if row.is_searched() {
                searched.push(i);
            } else if row.is_grabbed() {
                grabbed.push(i);
            } else if row.section() == Some(Section::Unchecked) {
                unchecked.push(i);
            } else {
                other.push(i);
            }
        }
        let has_actionable = !ready.is_empty() || !searched.is_empty() || !grabbed.is_empty();
        let mut items: Vec<DisplayItem> = ready
            .into_iter()
            .chain(searched)
            .chain(grabbed)
            .map(DisplayItem::Show)
            .collect();
        for (section, mut shows, expansion) in [
            (Section::Unchecked, unchecked, self.unchecked_expanded),
            (Section::Other, other, self.other_expanded),
        ] {
            if shows.is_empty() {
                continue;
            }
            let expanded = expansion.unwrap_or(!has_actionable);
            items.push(DisplayItem::Heading {
                section,
                count: shows.len(),
                expanded,
            });
            if expanded {
                // Stable: the library is already sorted by name.
                shows.sort_by_key(|&i| self.rows[i].show.standing().group());
                items.extend(shows.into_iter().map(DisplayItem::Show));
            }
        }
        items
    }
}

/// A worker → foreground message for Up Next.
pub enum UpNextMsg {
    /// Fresh disk-cache hits for the newly opened dialog; no network requests.
    Hydrated {
        screen: u64,
        rows: BTreeMap<Vec<String>, ShowRow>,
    },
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
    /// TVmaze returned HTTP 429; worker is waiting before retrying the show.
    RateLimited {
        check: u64,
        attempt: usize,
        max: usize,
        wait_secs: u64,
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
            Self::Hydrated { screen, rows } => f
                .debug_struct("Hydrated")
                .field("screen", screen)
                .field("count", &rows.len())
                .finish(),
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
            Self::RateLimited {
                check,
                attempt,
                max,
                wait_secs,
                n,
                total,
            } => f
                .debug_struct("RateLimited")
                .field("check", check)
                .field("attempt", attempt)
                .field("max", max)
                .field("wait_secs", wait_secs)
                .field("n", n)
                .field("total", total)
                .finish(),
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

/// The Up Next dialog: one schedule check or one episode search at a time.
pub struct UpNext {
    screen: u64,
    library: UpNextLibrary,
    status: String,
    check: CheckState,
    queue: SearchQueue,
    /// True when the dialog is closing because it handed a result to the main
    /// screen, so `closed()` preserves the selected show's pre-open cursor and
    /// tokens rather than overwriting them with the live list highlight.
    opened: bool,
    list: OptionList,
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
    submissions: Submissions,
    client: ProwlarrClient,
    limit: Magnitude,
    checks: Option<Checks>,
    spawn: Spawn,
    post: Mailbox,
    next_screen: u64,
    shut_down: bool,
}

impl UpNextHost {
    pub(crate) fn new(
        client: ProwlarrClient,
        limit: Magnitude,
        tvmaze_url: Option<String>,
        tvmaze_cache_path: Option<PathBuf>,
        spawn: Spawn,
        post: Mailbox,
    ) -> Self {
        Self {
            cache: None,
            submissions: Submissions::default(),
            client,
            limit,
            checks: tvmaze_url
                .map(|url| Checks::new(url, tvmaze_cache_path, spawn.clone(), post.clone())),
            spawn,
            post,
            next_screen: 0,
            shut_down: false,
        }
    }

    /// Count of ready (ungrabbed) shows once Up Next has checked schedules for
    /// this library snapshot, day, and indexer.
    pub(crate) fn ready_count(
        &self,
        open: Option<&UpNext>,
        library: Option<&Arc<LibraryScan>>,
        today: Date,
        indexer: Option<&str>,
    ) -> Option<usize> {
        let library = library?;
        let active = open
            .map(|u| &u.library)
            .or(self.cache.as_ref())
            .filter(|lib| lib.matches(library, today, indexer) && lib.checked_any)?;
        Some(active.ready_count())
    }

    /// Mark a show's covered ready episodes as grabbed (`✓`) after a successful
    /// grab from its results.
    pub(crate) fn mark_grabbed(
        &mut self,
        open: Option<&mut UpNext>,
        coverages: &[ReleaseCoverage],
    ) {
        let library = open.as_deref().map(|u| &u.library).or(self.cache.as_ref());
        self.submissions.record(coverages, |tokens| {
            let row = library?.rows.iter().find(|row| row.tokens == tokens)?;
            row.show.progress()
        });
        if let Some(up_next) = open {
            let prefer = up_next.highlighted_item();
            up_next.library.apply_submissions(&self.submissions);
            if up_next.queue.retarget(&up_next.library) {
                up_next.progressed();
            }
            up_next.sync_highlight(prefer);
        }
        if let Some(cached) = &mut self.cache {
            cached.apply_submissions(&self.submissions);
        }
    }

    /// Open the dialog, or say why it cannot open. Never contacts TVmaze.
    pub(crate) fn open(
        &mut self,
        library: Option<&Arc<LibraryScan>>,
        rescanning: bool,
        today: Date,
        indexer: Option<&str>,
    ) -> Result<UpNext, &'static str> {
        let Some(checks) = &self.checks else {
            return Err("Up Next needs air dates; TVmaze is disabled.");
        };
        let library = match library {
            Some(library) if !rescanning => library,
            _ => return Err("Library scan in progress; try Up Next when it finishes."),
        };
        let cached = self
            .cache
            .take()
            .filter(|cached| cached.matches(library, today, indexer));
        let fresh = cached.is_none();
        let library = cached
            .or_else(|| UpNextLibrary::new(library.clone(), today, indexer.map(str::to_owned)))
            .ok_or("Up Next needs a readable TV library with series folders.")?;
        let eligible = library.rows.iter().any(|row| row.show.is_eligible());
        let status = if library.checked_any {
            String::new()
        } else if eligible {
            "Check library series names with TVmaze; no downloads.".into()
        } else {
            "No eligible series to check.".into()
        };
        self.next_screen += 1;
        let screen = self.next_screen;
        let check = if fresh && eligible {
            checks.hydrate(screen, &library)
        } else {
            CheckState::Idle
        };
        let queue = SearchQueue::new(
            self.client.clone(),
            self.limit.clone(),
            library.indexer.clone(),
            self.spawn.clone(),
            self.post.clone(),
            screen,
        );
        let items = library.display_items();
        let selected_pos = library.selected_tokens.as_deref().and_then(|tokens| {
            items.iter().position(
                |item| matches!(item, DisplayItem::Show(i) if library.rows[*i].tokens == tokens),
            )
        });
        let is_ungrabbed_actionable = |item: &DisplayItem| matches!(item, DisplayItem::Show(i) if library.rows[*i].is_ungrabbed_actionable());
        let highlighted = match selected_pos {
            Some(pos) if matches!(items[pos], DisplayItem::Show(i) if library.rows[i].is_grabbed()) =>
            {
                // Auto-advance past a just-grabbed show onto the next ungrabbed
                // actionable show (wrapping to the top if none remain after it).
                items
                    .iter()
                    .enumerate()
                    .skip(library.cursor)
                    .find(|(_, item)| is_ungrabbed_actionable(item))
                    .or_else(|| {
                        items
                            .iter()
                            .enumerate()
                            .find(|(_, item)| is_ungrabbed_actionable(item))
                    })
                    .map_or(pos, |(idx, _)| idx)
            }
            Some(pos) => pos,
            None => library.cursor.min(items.len().saturating_sub(1)),
        };
        Ok(UpNext {
            screen,
            library,
            status,
            check,
            queue,
            opened: false,
            list: OptionList::new((!items.is_empty()).then_some(highlighted)),
        })
    }

    /// The dialog closed: stop its work and keep its rows for next time.
    pub(crate) fn closed(&mut self, mut up_next: UpNext) {
        up_next.check.cancel();
        up_next.queue.shutdown();
        if !up_next.opened {
            up_next.remember_cursor();
        }
        // An unfinished load has no session results yet. Retry on reopen;
        // its old screen's reply must not affect the new one.
        self.cache = (!up_next.check.loading()).then_some(up_next.library);
    }

    pub(crate) fn shutdown(&mut self) {
        self.shut_down = true;
    }

    /// Apply a worker message to the open dialog, if it is still the one
    /// the message belongs to. Returns a completed result to auto-open on the
    /// main screen when a single-show `Enter` search finishes with listings.
    pub(crate) fn apply(
        &mut self,
        up_next: Option<&mut UpNext>,
        msg: UpNextMsg,
        can_open: bool,
    ) -> Option<Box<SearchOutcome>> {
        match msg {
            UpNextMsg::Hydrated { screen, rows } => {
                if let Some(up_next) = up_next.filter(|u| u.screen == screen)
                    && up_next.check.loading()
                {
                    let request = std::mem::replace(&mut up_next.check, CheckState::Idle);
                    up_next.hydrated(rows, &self.submissions);
                    if let CheckState::CheckAfterLoad { force } = request {
                        self.check(up_next, force);
                    }
                }
            }
            UpNextMsg::Panicked { check, panic } => {
                // A cancelled or replaced check's panic is as stale as its
                // replies; the current one's is a bug and surfaces.
                let current = up_next.is_some_and(|u| u.check.id() == Some(check));
                if current && !self.shut_down {
                    std::panic::resume_unwind(panic);
                }
            }
            UpNextMsg::Search { screen, message } => {
                if let Some(up_next) = up_next.filter(|u| u.screen == screen) {
                    return up_next.search_message(message, can_open);
                }
            }
            UpNextMsg::Checked {
                check,
                row,
                result,
                n,
                total,
            } => {
                if let Some(up_next) = up_next.filter(|u| u.check.id() == Some(check)) {
                    up_next.checked(row, result, n, total, &self.submissions);
                }
            }
            UpNextMsg::RateLimited {
                check,
                attempt,
                max,
                wait_secs,
                n,
                total,
            } => {
                if let Some(up_next) = up_next.filter(|u| u.check.id() == Some(check)) {
                    up_next.status = format!(
                        "TVmaze rate limit ({n}/{total}) · waiting {wait_secs}s before retry {attempt}/{max}"
                    );
                }
            }
            UpNextMsg::CheckedAll { check, message } => {
                if let Some(up_next) = up_next.filter(|u| u.check.id() == Some(check)) {
                    up_next.check = CheckState::Idle;
                    up_next.status = message.into();
                }
            }
        }
        None
    }

    /// An unmodified key (see [`crate::tui::dialogs::plain`]): the
    /// screen's `r`, `R`, `i`, `a`, `z` and Esc, then the focused show list.
    pub(crate) fn key(&mut self, up_next: &mut UpNext, code: KeyCode, screen: Rect) -> UpNextReply {
        match code {
            KeyCode::Char('r') => self.check(up_next, false),
            KeyCode::Char('R') => self.check(up_next, true),
            KeyCode::Char('i') => {
                if let Some(row) = up_next
                    .highlighted_row()
                    .filter(|row| row.show.schedule().is_some())
                {
                    return UpNextReply::Details(ScheduleDetails::new(row));
                }
            }
            KeyCode::Char('a') => up_next.all_ready(),
            KeyCode::Char('z') => up_next.toggle_section(),
            KeyCode::Char(' ') => {
                if matches!(
                    up_next.highlighted_item(),
                    Some(DisplayItem::Heading { .. })
                ) {
                    up_next.toggle_section();
                }
            }
            KeyCode::Esc => return up_next.back(),
            KeyCode::Enter => return up_next.select(up_next.highlighted()),
            code => {
                let layout = up_next.layout(screen);
                let heights: Vec<usize> = layout.options.iter().map(Vec::len).collect();
                let count = layout.items.len();
                up_next.list.key(code, count, &heights, layout.list_rows);
            }
        }
        UpNextReply::Stay
    }

    fn check(&mut self, up_next: &mut UpNext, force: bool) {
        if up_next.queue.current().is_none()
            && let Some(checks) = &mut self.checks
            && let Some(status) = checks.request(&mut up_next.check, &mut up_next.library, force)
        {
            up_next.status = status;
        }
    }
}

impl UpNext {
    pub fn highlighted(&self) -> usize {
        self.list.highlighted().unwrap_or(0)
    }

    fn highlighted_item(&self) -> Option<DisplayItem> {
        let items = self.library.display_items();
        items.get(self.highlighted()).copied()
    }

    fn highlighted_row(&self) -> Option<&ShowRow> {
        match self.highlighted_item()? {
            DisplayItem::Show(index) => self.library.rows.get(index),
            DisplayItem::Heading { .. } => None,
        }
    }

    fn remember_cursor(&mut self) {
        self.library.cursor = self.highlighted();
        self.library.selected_tokens = self.highlighted_row().map(|r| r.tokens.clone());
    }

    fn sync_highlight(&mut self, prefer: Option<DisplayItem>) {
        let items = self.library.display_items();
        if items.is_empty() {
            self.list.reset(None);
            return;
        }
        let heading = |wanted| {
            items.iter().position(
                |item| matches!(item, DisplayItem::Heading { section, .. } if *section == wanted),
            )
        };
        // A hidden show belongs on its own heading, never a nearby
        // actionable row. If a heading vanished prefer another heading.
        let target = match prefer {
            Some(DisplayItem::Show(i)) => items
                .iter()
                .position(|item| *item == DisplayItem::Show(i))
                .or_else(|| self.library.rows[i].section().and_then(heading)),
            Some(DisplayItem::Heading { section, .. }) => heading(section).or_else(|| {
                items
                    .iter()
                    .position(|item| matches!(item, DisplayItem::Heading { .. }))
            }),
            None => None,
        }
        .unwrap_or_else(|| self.highlighted().min(items.len() - 1));
        self.list.highlight(Some(target));
    }

    fn busy(&self) -> bool {
        self.check.busy() || self.queue.current().is_some()
    }

    /// Within a section, `z` toggles that section. From a primary show,
    /// preserve the shortcut to Other, falling back to Unchecked if alone.
    fn toggle_target(&self, items: &[DisplayItem]) -> Option<(Section, bool)> {
        let selected = match *items.get(self.highlighted())? {
            DisplayItem::Heading {
                section, expanded, ..
            } => return Some((section, expanded)),
            DisplayItem::Show(i) => self.library.rows[i].section(),
        };
        items.iter().rev().find_map(|item| match *item {
            DisplayItem::Heading {
                section, expanded, ..
            } if selected.is_none_or(|s| s == section) => Some((section, expanded)),
            _ => None,
        })
    }

    fn toggle_section(&mut self) {
        let items = self.library.display_items();
        if let Some((section, expanded)) = self.toggle_target(&items) {
            *self.library.expansion(section) = Some(!expanded);
            self.sync_highlight(items.get(self.highlighted()).copied());
        }
    }

    fn hydrated(&mut self, mut rows: BTreeMap<Vec<String>, ShowRow>, submissions: &Submissions) {
        let loaded = rows.len();
        if loaded == 0 {
            return;
        }
        let previous = self.highlighted_item();
        for row in &mut self.library.rows {
            if let Some(cached) = rows.remove(&row.tokens) {
                *row = cached;
                row.apply_submissions(submissions);
            }
        }
        self.library.checked_any = true;
        self.follow_selection(previous, self.library.rows.iter().any(ShowRow::is_ready));
        self.status = format!(
            "Loaded {loaded} cached schedule{}",
            if loaded == 1 { "" } else { "s" }
        );
    }

    fn checked(
        &mut self,
        index: usize,
        result: Result<Option<ShowSchedule>, AirdatesError>,
        n: usize,
        total: usize,
        submissions: &Submissions,
    ) {
        let previous = self.highlighted_item();
        match result {
            Ok(schedule) => {
                self.library.record_schedule(index, schedule);
                self.library.rows[index].apply_submissions(submissions);
                self.library.checked_any = true;
            }
            Err(error) => {
                let row = &mut self.library.rows[index];
                row.show.record_failure();
                row.outcome = None;
                row.lookup_complete = false;
                row.note = error.to_string();
            }
        }
        self.follow_selection(previous, self.library.rows[index].is_ready());
        self.status = format!("Checked {n}/{total}");
    }

    fn follow_selection(&mut self, previous: Option<DisplayItem>, ready: bool) {
        let awaiting_first = matches!(
            previous,
            Some(DisplayItem::Heading {
                section: Section::Unchecked,
                ..
            })
        ) && self.highlighted() == 0;
        if awaiting_first && ready {
            // Jump from the initial heading to the first READY result, but
            // don't steal selection from a show the user is following.
            self.list.highlight(Some(0));
        } else {
            if let Some(DisplayItem::Show(i)) = previous
                && let Some(section) = self.library.rows[i].section()
            {
                self.library.expansion(section).get_or_insert(true);
            }
            self.sync_highlight(previous);
        }
    }

    fn all_ready(&mut self) {
        if self.busy() {
            return;
        }
        self.queue.all_ready(&self.library);
        if self.queue.current().is_some() {
            self.progressed();
        }
    }

    fn select(&mut self, display_index: usize) -> UpNextReply {
        if self.busy() {
            return UpNextReply::Stay;
        }
        let items = self.library.display_items();
        let Some(&item) = items.get(display_index) else {
            return UpNextReply::Stay;
        };
        match item {
            DisplayItem::Heading { .. } => {
                self.toggle_section();
                UpNextReply::Stay
            }
            DisplayItem::Show(index) => {
                let Some(row) = self.library.rows.get(index) else {
                    return UpNextReply::Stay;
                };
                if row.outcome.is_none() && !row.is_ready() {
                    return UpNextReply::Stay;
                }
                self.library.cursor = display_index;
                self.library.selected_tokens = Some(row.tokens.clone());
                if let Some(outcome) = &row.outcome {
                    self.opened = true;
                    return UpNextReply::Open(Box::new(outcome.clone()));
                }
                self.queue.single(&self.library, index);
                self.progressed();
                UpNextReply::Stay
            }
        }
    }

    fn active_search_progress(&self) -> Option<String> {
        let state = self.queue.searching()?;
        Some(match state.targets() {
            Some(targets) if targets > 0 => {
                format!("searching {}/{targets} indexers…", state.answered())
            }
            _ => "searching…".to_owned(),
        })
    }

    fn progressed(&mut self) {
        let Some(state) = self.queue.searching() else {
            self.status = "Search complete".into();
            return;
        };
        let progress = match state.targets() {
            Some(targets) if targets > 0 => format!("{}/{targets} indexers", state.answered()),
            _ => "finding indexers".to_owned(),
        };
        self.status = if self.queue.queued() == 0 {
            format!("{} · {progress}", terminal_text(&state.request.query))
        } else {
            format!(
                "{} · {progress} · {} queued",
                terminal_text(&state.request.query),
                self.queue.queued()
            )
        };
    }

    fn search_message(
        &mut self,
        message: SearchMessage,
        can_open: bool,
    ) -> Option<Box<SearchOutcome>> {
        let update = self.queue.handle(&self.library, message)?;
        self.progressed();
        let QueueUpdate::Finished {
            index,
            single,
            result,
        } = update
        else {
            return None;
        };
        let prefer = if single {
            Some(DisplayItem::Show(index))
        } else {
            self.highlighted_item()
        };
        let row = &mut self.library.rows[index];
        let summary = format_ready_summary(&row.show.outstanding()).unwrap_or_default();
        match result {
            Ok(outcome) => {
                row.note = if outcome.request.episode_target.is_none() {
                    format!("{summary} · {} listings (season)", outcome.len())
                } else {
                    format!("{summary} · {} exact listings", outcome.len())
                };
                let failures = outcome.status.indexers.failures.len();
                if failures > 0 {
                    row.note += &format!(" · {failures} indexer(s) failed");
                }
                if single {
                    self.library.selected_tokens = Some(row.tokens.clone());
                    if outcome.is_empty() {
                        self.status =
                            format!("{} · 0 listings", terminal_text(&outcome.request.query));
                    } else if can_open {
                        self.opened = true;
                        row.outcome = Some((*outcome).clone());
                        return Some(outcome);
                    }
                }
                row.outcome = Some(*outcome);
            }
            Err(error) => {
                row.note = format!("{summary} · {error}");
                if single {
                    self.status =
                        format!("{} · {}", terminal_text(&row.name), terminal_text(&error));
                }
            }
        }
        self.sync_highlight(prefer);
        None
    }

    fn back(&mut self) -> UpNextReply {
        if self.check.cancel() {
            self.status = "Schedule check cancelled".into();
        } else if self.queue.cancel() {
            self.status = "Search cancelled · completed results kept".into();
        } else {
            self.remember_cursor();
            return UpNextReply::Close;
        }
        UpNextReply::Stay
    }

    // ── drawing ─────────────────────────────────────────────────────

    fn hints_line(&self, items: &[DisplayItem], can_check: bool) -> Line<'static> {
        let mut hints = Vec::new();
        let busy = self.busy();
        if busy {
            hints.push((BACK_KEYS, "cancel"));
        } else {
            if can_check {
                hints.push(("r", "check dates"));
            }
            if self.library.checked_any {
                hints.push(("R", "refresh"));
            }
            if self.library.rows.iter().any(ShowRow::is_ready) {
                hints.push(("a", "search all ready"));
            }
        }
        match items.get(self.highlighted()) {
            Some(DisplayItem::Show(i)) => {
                let row = &self.library.rows[*i];
                if !busy {
                    if row.outcome.is_some() {
                        hints.push(("Enter", "open results"));
                    } else if row.is_ready() {
                        hints.push(("Enter", "search"));
                    }
                }
                if row.show.schedule().is_some() {
                    hints.push(("i", "dates"));
                }
                if let Some((section, expanded)) = self.toggle_target(items) {
                    hints.push((
                        "z",
                        match (section, expanded) {
                            (Section::Unchecked, true) => "collapse unchecked",
                            (Section::Unchecked, false) => "expand unchecked",
                            (Section::Other, true) => "collapse other",
                            (Section::Other, false) => "expand other",
                        },
                    ));
                }
            }
            Some(DisplayItem::Heading { expanded, .. }) => {
                let keys = if busy { "Space/z" } else { "Enter/Space/z" };
                hints.push((keys, if *expanded { "collapse" } else { "expand" }));
            }
            None => {}
        }
        if !busy {
            hints.push((BACK_KEYS, "back"));
        }
        key_hints(hints)
    }

    fn describe_item(&self, item: DisplayItem, name_width: usize) -> Line<'static> {
        match item {
            DisplayItem::Show(i) => {
                let searching = (self.queue.current() == Some(i))
                    .then(|| self.active_search_progress())
                    .flatten();
                self.library.rows[i].describe(searching.as_deref(), name_width)
            }
            DisplayItem::Heading {
                section,
                count,
                expanded,
            } => {
                let arrow = if expanded { "▾" } else { "▸" };
                if section == Section::Unchecked {
                    return Line::styled(format!("{arrow} Unchecked ({count})"), BOLD);
                }
                let mut caught = 0;
                let mut ended = 0;
                for row in &self.library.rows {
                    match row.show.standing() {
                        UpNextStanding::CaughtUp(_) => caught += 1,
                        UpNextStanding::Ended => ended += 1,
                        _ => {}
                    }
                }
                let issues = count - caught - ended;
                let mut line = Line::styled(format!("{arrow} Other ({count})"), BOLD);
                for (n, label) in [
                    (caught, "caught up"),
                    (ended, "ended"),
                    (issues, if issues == 1 { "issue" } else { "issues" }),
                ] {
                    if n > 0 {
                        line.push_span(Span::styled(format!(" · {n} {label}"), MUTED));
                    }
                }
                line
            }
        }
    }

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
        let items = self.library.display_items();
        // An interrupted forced refresh keeps previously checked rows usable.
        // Don't count their last known statuses as never-checked schedules.
        let (mut pending, mut refresh, mut failed) = (0, 0, 0);
        for row in self
            .library
            .rows
            .iter()
            .filter(|row| self.library.checkable(row))
        {
            match row.show.standing() {
                UpNextStanding::NotChecked => pending += 1,
                UpNextStanding::Issue(Issue::LookupFailed) => failed += 1,
                _ => refresh += 1,
            }
        }
        let mut title = Line::styled("Up Next", BOLD);
        if self.library.checked_any {
            title.push_span(Span::styled(
                format!(" · {} ready", self.library.ready_count()),
                SUCCESS,
            ));
        }
        for (n, label) in [
            (pending, "pending"),
            (refresh, "to refresh"),
            (failed, "failed"),
        ] {
            if n > 0 {
                title.push_span(Span::styled(format!(" · {n} {label}"), MUTED));
            }
        }
        let status = wrap_content(&Line::raw(terminal_text(&self.status)), cells);
        let can_check = pending + refresh + failed > 0;
        let hints = wrap_content(&self.hints_line(&items, can_check), cells);
        let name_width = items
            .iter()
            .filter_map(|item| match *item {
                DisplayItem::Show(i) => Some(measure_cells(
                    terminal_text(&self.library.rows[i].name).chars(),
                )),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            .min(cells / 3);
        let list_rows = usize::from(content.height).saturating_sub(1 + status.len() + hints.len());
        let wrap = |w: usize| -> Vec<Vec<Line<'static>>> {
            items
                .iter()
                .map(|&item| wrap_content(&self.describe_item(item, name_width), w.max(1)))
                .collect()
        };
        let mut options = wrap(cells);
        if options.iter().map(Vec::len).sum::<usize>() > list_rows {
            options = wrap(cells.saturating_sub(1));
        }
        UpNextLayout {
            rect,
            content,
            title,
            status,
            hints,
            list_rows,
            items,
            options,
        }
    }

    pub(crate) fn draw(&mut self, buf: &mut Buffer, screen: Rect) {
        let layout = self.layout(screen);
        frame_box(buf, layout.rect);
        let area = layout.content;
        let rows = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        let mut y = area.y;
        let mut band = |lines: &[Line<'_>], y: &mut u16| {
            let band = Rect {
                y: *y,
                height: rows(lines.len()),
                ..area
            }
            .intersection(area);
            draw_lines(buf, band, lines, 0);
            *y = y.saturating_add(rows(lines.len()));
        };
        band(&[layout.title], &mut y);
        band(&layout.status, &mut y);
        let list = Rect {
            y,
            height: rows(layout.list_rows),
            ..area
        }
        .intersection(area);
        // Status, hints and row heights can all change without a keypress.
        // Keep the selection in view with the least possible scrolling.
        self.list.highlight(self.list.highlighted());
        self.list.draw(buf, list, &layout.options, HIGHLIGHT);
        let hints = Rect {
            y: y.saturating_add(rows(layout.list_rows)),
            height: rows(layout.hints.len()),
            ..area
        }
        .intersection(area);
        draw_lines(buf, hints, &layout.hints, 0);
    }
}

struct UpNextLayout {
    rect: Rect,
    content: Rect,
    title: Line<'static>,
    status: Vec<Line<'static>>,
    hints: Vec<Line<'static>>,
    list_rows: usize,
    items: Vec<DisplayItem>,
    options: Vec<Vec<Line<'static>>>,
}

/// One show's ready episodes, older gaps and upcoming dates. Esc or Enter goes back.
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

    fn sheet(&self, screen: Rect) -> Sheet {
        let spec = SheetSpec {
            width: default_width(screen.width),
            pad: (1, 1),
            gutter: false,
            title: Vec::new(),
            body_cap: percent(screen.height, 60),
            footer: vec![key_hints([(format!("{BACK_KEYS} or Enter"), "back")])],
        };
        // Keep the keys visible even if the show name needs truncation.
        let title = wrap_text(
            &Line::styled(terminal_text(&self.name), BOLD),
            spec.content_width(),
        );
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
}

#[cfg(test)]
#[path = "up_next/tests.rs"]
mod tests;
