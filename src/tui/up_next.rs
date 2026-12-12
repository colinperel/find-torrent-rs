//! Library-wide schedule review; only a separate, explicit action searches
//! Prowlarr.
//!
//! Opening Up Next never contacts TVmaze (though fresh entries from the local
//! disk cache under `XDG_STATE_HOME` are loaded immediately): `r` checks
//! unchecked dates one show at a time (waiting and retrying on TVmaze rate
//! limits), `R` forces a fresh TVmaze refresh, `a` or Enter searches ready
//! shows one at a time through Up Next's own [`SearchController`], and Enter
//! on a searched show hands its cached result to the main screen. Completed
//! rows are kept for the session while the library, day and indexer stay the
//! same. Workers never touch rows: they post [`UpNextMsg`]s, and cancelling
//! drops the not-yet-started shows and every later reply.

use std::any::Any;
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, Utc};
use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use tokio_util::sync::CancellationToken;

use crate::airdates::{
    AirdatesError, Episode, SCHEDULE_CACHE_TTL, ScheduleCache, ShowSchedule,
    fetch_schedule_with_retry_after,
};
use crate::client::ProwlarrClient;
use crate::formatting::terminal_text;
use crate::library::{
    EpisodeProgress, LibraryScan, ReleaseCoverage, UpNextSearchPlan, episode_progress,
    format_episode_ranges, format_ready_summary, up_next_search_plan,
};
use crate::models::{Magnitude, category_ids};
use crate::titles::EpisodeTarget;
use crate::tui::dialogs::chrome::{
    Scroll, Sheet, SheetSpec, centered, default_width, draw_lines, frame_box, percent, wrap_content,
};
use crate::tui::dialogs::options::OptionList;
use crate::tui::dialogs::{Mailbox, WorkflowMsg};
use crate::tui::presentation::{
    ACCENT, BOLD, GRABBED_GLYPH, MUTED, SUCCESS, WARNING, key_hints, wrap_text,
};
use crate::tui::search::{Post, SearchController, SearchMessage, SearchUpdate, Spawn};
use crate::tui::state::{SearchOutcome, SearchRequest};

const HIGHLIGHT: Style = Style::new()
    .fg(Color::Magenta)
    .add_modifier(Modifier::BOLD.union(Modifier::REVERSED));

/// Escalating wait intervals when TVmaze returns HTTP 429 without a
/// `Retry-After` header (TVmaze's window is ~20 requests / 10 seconds).
const RATE_LIMIT_BACKOFF: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(10),
];

/// `S01E04`.
pub fn episode_label(Episode(season, number): &Episode) -> String {
    format!("S{:0>2}E{:0>2}", season.to_string(), number.to_string())
}

fn same_search_target(a: &UpNextSearchPlan, b: &UpNextSearchPlan) -> bool {
    match (a, b) {
        (UpNextSearchPlan::Episode(a), UpNextSearchPlan::Episode(b)) => a == b,
        (
            UpNextSearchPlan::Season { season: a, .. },
            UpNextSearchPlan::Season { season: b, .. },
        ) => a == b,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum OtherOrder {
    CaughtUp,
    Ended,
    NotChecked,
    Issue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayItem {
    Show(usize),
    OtherToggle { count: usize, expanded: bool },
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
    pub submitted: BTreeSet<Episode>,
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
            submitted: BTreeSet::new(),
        }
    }

    /// All aired-but-missing episodes after the owned frontier of a running show.
    pub fn ready_episodes(&self) -> &[Episode] {
        self.progress
            .as_ref()
            .map_or(&[], |p| p.ready_episodes.as_slice())
    }

    /// Aired-since-owned episodes not yet submitted for grab this session.
    pub fn outstanding_ready_episodes(&self) -> Vec<Episode> {
        self.ready_episodes()
            .iter()
            .filter(|ep| !self.submitted.contains(ep))
            .cloned()
            .collect()
    }

    /// The first outstanding aired episode after the owned frontier of a running show.
    pub fn target(&self) -> Option<Episode> {
        self.ready_episodes()
            .iter()
            .find(|ep| !self.submitted.contains(ep))
            .cloned()
    }

    /// Search strategy for this show's outstanding ready episodes (exact
    /// episode, or season fallback when >=3 episodes in the target season
    /// have aired).
    pub fn search_plan(&self) -> Option<UpNextSearchPlan> {
        up_next_search_plan(&self.outstanding_ready_episodes())
    }

    fn is_grabbed(&self) -> bool {
        !self.submitted.is_empty() && self.target().is_none()
    }

    fn is_ready(&self) -> bool {
        self.outcome.is_none() && self.target().is_some()
    }

    fn is_searched(&self) -> bool {
        self.outcome.is_some() && self.target().is_some()
    }

    fn is_ungrabbed_actionable(&self) -> bool {
        self.is_ready() || self.is_searched()
    }

    fn is_primary(&self) -> bool {
        self.is_ready() || self.is_searched() || self.is_grabbed()
    }

    fn other_order(&self) -> OtherOrder {
        if !self.lookup_complete && self.note == "not checked" {
            OtherOrder::NotChecked
        } else if self.schedule.is_some()
            && (self.note.starts_with("caught up") || self.note == "no new aired episodes")
        {
            OtherOrder::CaughtUp
        } else if self
            .schedule
            .as_ref()
            .and_then(ShowSchedule::status)
            .is_some_and(|s| s != "Running")
        {
            OtherOrder::Ended
        } else {
            OtherOrder::Issue
        }
    }

    fn mark_grabbed(&mut self, coverages: &[ReleaseCoverage]) -> bool {
        let covered: Vec<Episode> = self
            .ready_episodes()
            .iter()
            .filter(|ep| {
                coverages
                    .iter()
                    .any(|cov| cov.tokens() == self.tokens && cov.covers(ep))
            })
            .cloned()
            .collect();
        let mut newly_submitted = false;
        for ep in covered {
            if self.submitted.insert(ep) {
                newly_submitted = true;
            }
        }
        if !newly_submitted {
            return false;
        }
        let outstanding = self.outstanding_ready_episodes();
        if let Some(summary) = format_ready_summary(&outstanding) {
            // Outstanding ready episodes remain: clear any stale search outcome
            // so `a` and `Enter` target the remaining episodes.
            self.outcome = None;
            self.note = format!("ready {summary}");
        } else if self.outcome.is_none() {
            let submitted: Vec<_> = self.submitted.iter().cloned().collect();
            let summary = format_episode_ranges(&submitted).join(", ");
            self.note = format!("submitted {summary}");
        }
        true
    }

    fn apply_schedule(
        &mut self,
        schedule: Option<ShowSchedule>,
        progress: Option<EpisodeProgress>,
    ) {
        self.schedule = schedule;
        self.lookup_complete = true;
        // Clear any prior search outcome so `note` and `outcome` never diverge
        // across an explicit `R` refresh.
        self.outcome = None;
        let mut note = "no unique matching series".to_owned();
        if let (Some(schedule), Some(progress)) = (&self.schedule, progress) {
            self.submitted
                .retain(|ep| progress.ready_episodes.contains(ep));
            let outstanding: Vec<Episode> = progress
                .ready_episodes
                .iter()
                .filter(|ep| !self.submitted.contains(ep))
                .cloned()
                .collect();
            note = if let Some(summary) = format_ready_summary(&outstanding) {
                format!("ready {summary}")
            } else if !self.submitted.is_empty() {
                let submitted: Vec<_> = self.submitted.iter().cloned().collect();
                let summary = format_episode_ranges(&submitted).join(", ");
                format!("submitted {summary}")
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
            self.progress = Some(progress);
        } else {
            self.progress = None;
            self.submitted.clear();
        }
        self.note = note;
    }

    pub fn describe(&self, searching: Option<&str>) -> Line<'static> {
        let mut text = Line::default();
        if let Some(progress) = searching {
            text.push_span(Span::styled("SEARCHING ", ACCENT.patch(BOLD)));
            text.push_span(Span::styled(terminal_text(&self.name), BOLD));
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled(terminal_text(progress), ACCENT));
        } else if self.is_ready() {
            text.push_span(Span::styled("READY ", SUCCESS.patch(BOLD)));
            text.push_span(Span::styled(terminal_text(&self.name), BOLD));
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled(terminal_text(&self.note), SUCCESS));
        } else if self.is_grabbed() {
            text.push_span(Span::styled(
                format!("{GRABBED_GLYPH} "),
                SUCCESS.patch(BOLD),
            ));
            text.push_span(Span::styled(terminal_text(&self.name), BOLD));
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled("grabbed", SUCCESS));
            text.push_span(Span::styled(
                format!(" · {}", terminal_text(&self.note)),
                MUTED,
            ));
        } else if self.is_searched() {
            text.push_span(Span::styled("SEARCHED ", ACCENT.patch(BOLD)));
            text.push_span(Span::styled(terminal_text(&self.name), BOLD));
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled(terminal_text(&self.note), ACCENT));
        } else {
            text.push_span(Span::styled(terminal_text(&self.name), BOLD));
            let note_style = match self.other_order() {
                OtherOrder::Issue => WARNING,
                _ => MUTED,
            };
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled(terminal_text(&self.note), note_style));
        }
        if !self.submitted.is_empty() && !self.is_grabbed() {
            let submitted: Vec<_> = self.submitted.iter().cloned().collect();
            let summary = format_episode_ranges(&submitted).join(", ");
            text.push_span(Span::styled(" · ", MUTED));
            text.push_span(Span::styled(format!("submitted {summary}"), MUTED));
        }
        if let Some(progress) = &self.progress {
            let gaps = &progress.backlog;
            if !gaps.is_empty() {
                let shown: Vec<_> = gaps.iter().take(3).map(episode_label).collect();
                text.push_span(Span::styled(
                    format!(" · older gaps: {}", shown.join(", ")),
                    MUTED,
                ));
                if gaps.len() > 3 {
                    text.push_span(Span::styled(format!(" (+{})", gaps.len() - 3), MUTED));
                }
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
        if let Some(progress) = &self.progress {
            let outstanding = self.outstanding_ready_episodes();
            if !outstanding.is_empty() {
                let ready = format_episode_ranges(&outstanding).join(", ");
                body.extend(["".into(), "Ready (aired since last owned)".into()]);
                let mut line = ready;
                if matches!(self.search_plan(), Some(UpNextSearchPlan::Season { .. })) {
                    line.push_str(" (searches season for packs & episodes)");
                }
                body.push(line);
            }
            if !self.submitted.is_empty() {
                let submitted: Vec<_> = self.submitted.iter().cloned().collect();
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
    today: NaiveDate,
    indexer: Option<String>,
    pub rows: Vec<ShowRow>,
    pub cursor: usize,
    selected_tokens: Option<Vec<String>>,
    /// `None` auto-expands the non-actionable section until actionable shows
    /// exist; explicit `z`/toggle locks `Some(bool)`.
    other_expanded: Option<bool>,
    checked_any: bool,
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
            selected_tokens: None,
            other_expanded: None,
            checked_any: false,
        })
    }

    /// Reusable for this snapshot, day and indexer.
    fn matches(&self, library: &Arc<LibraryScan>, today: NaiveDate, indexer: Option<&str>) -> bool {
        Arc::ptr_eq(&self.library, library)
            && self.today == today
            && self.indexer.as_deref() == indexer
    }

    fn series_eligible(&self, row: &ShowRow) -> bool {
        let series = self
            .library
            .episodes()
            .and_then(|index| index.series().get(&row.tokens));
        series.is_some_and(|s| !s.is_incomplete() && !s.episodes().is_empty())
    }

    fn checkable(&self, row: &ShowRow) -> bool {
        !row.lookup_complete && self.series_eligible(row)
    }

    fn progress(&self, row: &ShowRow, schedule: &ShowSchedule) -> Option<EpisodeProgress> {
        let series = self.library.episodes()?.series().get(&row.tokens)?;
        Some(episode_progress(schedule, series.episodes(), self.today))
    }

    /// Pre-populate rows from a fresh local disk cache without network I/O.
    fn hydrate_from_cache(&mut self, cache: &ScheduleCache, base_url: &str) -> usize {
        let now = Utc::now();
        let mut loaded = 0;
        for i in 0..self.rows.len() {
            if !self.checkable(&self.rows[i]) {
                continue;
            }
            let name = self.rows[i].name.clone();
            let Some(cached) = cache.get(base_url, true, &name, now, SCHEDULE_CACHE_TTL) else {
                continue;
            };
            let progress = cached
                .as_ref()
                .and_then(|s| self.progress(&self.rows[i], s));
            self.rows[i].apply_schedule(cached, progress);
            loaded += 1;
        }
        if loaded > 0 {
            self.checked_any = true;
        }
        loaded
    }

    /// Count of checked shows that still have ungrabbed ready episodes.
    fn ready_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.target().is_some())
            .count()
    }

    fn mark_grabbed(&mut self, coverages: &[ReleaseCoverage]) {
        for row in &mut self.rows {
            row.mark_grabbed(coverages);
        }
    }

    fn other_expanded(&self, has_actionable: bool) -> bool {
        self.other_expanded.unwrap_or(!has_actionable)
    }

    fn display_items(&self) -> Vec<DisplayItem> {
        let mut ready = Vec::new();
        let mut searched = Vec::new();
        let mut grabbed = Vec::new();
        let mut other = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            if row.is_ready() {
                ready.push(i);
            } else if row.is_searched() {
                searched.push(i);
            } else if row.is_grabbed() {
                grabbed.push(i);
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
        if !other.is_empty() {
            let expanded = self.other_expanded(has_actionable);
            items.push(DisplayItem::OtherToggle {
                count: other.len(),
                expanded,
            });
            if expanded {
                other.sort_by(|&a, &b| {
                    self.rows[a]
                        .other_order()
                        .cmp(&self.rows[b].other_order())
                        .then_with(|| self.rows[a].name.cmp(&self.rows[b].name))
                });
                items.extend(other.into_iter().map(DisplayItem::Show));
            }
        }
        items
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
    /// True when the current search was started by `Enter` on one show (so
    /// it auto-opens on results instead of staying in the modal), false for `a`
    /// batch searches.
    single_search: bool,
    /// True when the dialog is closing because it handed a result to the main
    /// screen, so `closed()` preserves the selected show's pre-open cursor and
    /// tokens rather than overwriting them with the live list highlight.
    opened: bool,
    search: SearchController,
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
    client: ProwlarrClient,
    limit: Magnitude,
    tvmaze_url: Option<String>,
    tvmaze_cache_path: Option<PathBuf>,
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
        tvmaze_cache_path: Option<PathBuf>,
        spawn: Spawn,
        post: Mailbox,
    ) -> Self {
        Self {
            cache: None,
            client,
            limit,
            tvmaze_url,
            tvmaze_cache_path,
            spawn,
            post,
            next_screen: 0,
            next_check: 0,
            shut_down: false,
        }
    }

    /// Count of ready (ungrabbed) shows once Up Next has checked schedules for
    /// this library snapshot, day, and indexer.
    pub(crate) fn ready_count(
        &self,
        open: Option<&UpNext>,
        library: Option<&Arc<LibraryScan>>,
        today: NaiveDate,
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
        if let Some(up_next) = open {
            let prefer = up_next.highlighted_item();
            let before_ready = up_next.library.ready_count();
            let current = up_next.current;
            let prev_plan = current.and_then(|i| up_next.library.rows[i].search_plan());
            up_next.library.mark_grabbed(coverages);
            if let Some(index) = current {
                let row = &up_next.library.rows[index];
                let new_plan = row.search_plan();
                let invalidated = prev_plan.as_ref().is_some_and(|prev| {
                    new_plan
                        .as_ref()
                        .is_none_or(|next| !same_search_target(prev, next))
                });
                if invalidated {
                    let still_ready = row.is_ready();
                    up_next.search.cancel();
                    up_next.current = None;
                    if still_ready {
                        up_next.queue.push_front(index);
                    }
                    up_next.start_next();
                }
            }
            let after_ready = up_next.library.ready_count();
            if !up_next.busy() && before_ready != after_ready {
                up_next.status = format!("{after_ready} ready · r checks remaining · R refreshes");
            }
            up_next.sync_highlight(prefer);
        }
        if let Some(cached) = &mut self.cache {
            cached.mark_grabbed(coverages);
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
        let Some(tvmaze_url) = self.tvmaze_url.clone() else {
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
        let (library, status) = match cached {
            Some(cached) => {
                let status = if cached.checked_any {
                    format!(
                        "{} ready · r checks remaining · R refreshes",
                        cached.ready_count()
                    )
                } else {
                    "r checks library series names with TVmaze; no downloads.".into()
                };
                (cached, status)
            }
            None => {
                let mut lib =
                    UpNextLibrary::new(library.clone(), today, indexer.map(str::to_owned))
                        .ok_or("Up Next needs a readable TV library with series folders.")?;
                let loaded = self
                    .tvmaze_cache_path
                    .as_deref()
                    .map(|path| {
                        let disk = ScheduleCache::load(path, Utc::now(), SCHEDULE_CACHE_TTL);
                        lib.hydrate_from_cache(&disk, &tvmaze_url)
                    })
                    .unwrap_or(0);
                let status = if loaded > 0 {
                    let unchecked = lib.rows.iter().filter(|r| lib.checkable(r)).count();
                    let ready = lib.ready_count();
                    if unchecked == 0 {
                        format!(
                            "Loaded {loaded} cached schedule{} · {ready} ready · R refreshes",
                            if loaded == 1 { "" } else { "s" }
                        )
                    } else {
                        format!(
                            "Loaded {loaded} cached schedule{} · {ready} ready · r checks {unchecked} remaining",
                            if loaded == 1 { "" } else { "s" }
                        )
                    }
                } else {
                    "r checks library series names with TVmaze; no downloads.".into()
                };
                (lib, status)
            }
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
            checking: None,
            queue: VecDeque::new(),
            current: None,
            single_search: false,
            opened: false,
            search,
            list: OptionList::new((!items.is_empty()).then_some(highlighted)),
        })
    }

    /// The dialog closed: stop its work and keep its rows for next time.
    pub(crate) fn closed(&mut self, mut up_next: UpNext) {
        if let Some(check) = up_next.checking.take() {
            check.cancel.cancel();
        }
        up_next.queue.clear();
        up_next.search.shutdown();
        if !up_next.opened {
            up_next.remember_cursor();
        }
        self.cache = Some(up_next.library);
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
                if let Some(up_next) =
                    up_next.filter(|u| u.checking.as_ref().is_some_and(|c| c.id == check))
                {
                    up_next.checked(row, result, n, total);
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
                if let Some(up_next) =
                    up_next.filter(|u| u.checking.as_ref().is_some_and(|c| c.id == check))
                {
                    up_next.status = format!(
                        "TVmaze rate limit ({n}/{total}) · waiting {wait_secs}s before retry {attempt}/{max} · Esc cancels"
                    );
                }
            }
            UpNextMsg::CheckedAll { check, message } => {
                if let Some(up_next) =
                    up_next.filter(|u| u.checking.as_ref().is_some_and(|c| c.id == check))
                {
                    up_next.checking = None;
                    let ready = up_next.library.ready_count();
                    up_next.status = format!("{message} · {ready} ready");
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
                if let Some(row) = up_next.highlighted_row() {
                    return UpNextReply::Details(ScheduleDetails::new(row));
                }
            }
            KeyCode::Char('a') => up_next.all_ready(),
            KeyCode::Char('z') => up_next.toggle_other(),
            KeyCode::Char(' ') => {
                if matches!(
                    up_next.highlighted_item(),
                    Some(DisplayItem::OtherToggle { .. })
                ) {
                    up_next.toggle_other();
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
        if up_next.checking.is_some() || up_next.current.is_some() {
            return;
        }
        let Some(url) = self.tvmaze_url.clone() else {
            return;
        };
        if force {
            for i in 0..up_next.library.rows.len() {
                if up_next.library.series_eligible(&up_next.library.rows[i]) {
                    up_next.library.rows[i].lookup_complete = false;
                }
            }
        }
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
                "No unchecked series · R refreshes from TVmaze · L rescans library".into();
            return;
        }
        self.next_check += 1;
        let check = Check {
            id: self.next_check,
            cancel: CancellationToken::new(),
        };
        up_next.status = format!("Checking dates for {} shows · Esc cancels", unchecked.len());
        let (id, cancel, post) = (check.id, check.cancel.clone(), self.post.clone());
        let cache_path = self.tvmaze_cache_path.clone();
        up_next.checking = Some(check);
        let panicked = self.post.clone();
        (self.spawn)(Box::pin(async move {
            let work = tokio::spawn(check_worker(url, cache_path, unchecked, id, cancel, post));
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

async fn persist_cache(cache: Option<ScheduleCache>, path: Option<PathBuf>, dirty: bool) {
    if !dirty {
        return;
    }
    let (Some(cache), Some(path)) = (cache, path) else {
        return;
    };
    let _ = tokio::task::spawn_blocking(move || {
        let _ = cache.save(&path);
    })
    .await;
}

/// Look up each show in turn, waiting and retrying on TVmaze HTTP 429 rate
/// limits, and persisting confirmed results to the local schedule cache.
async fn check_worker(
    url: String,
    cache_path: Option<PathBuf>,
    rows: Vec<(usize, String)>,
    check: u64,
    cancel: CancellationToken,
    post: Mailbox,
) {
    let total = rows.len();
    let send = |msg| post(WorkflowMsg::UpNext(msg));
    let mut disk_cache = match cache_path.clone() {
        Some(path) => tokio::task::spawn_blocking(move || {
            ScheduleCache::load(&path, Utc::now(), SCHEDULE_CACHE_TTL)
        })
        .await
        .ok(),
        None => None,
    };
    let mut cache_dirty = false;
    for (n, (row, name)) in rows.into_iter().enumerate() {
        let mut attempt = 0;
        let result = loop {
            let outcome = tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    persist_cache(disk_cache, cache_path, cache_dirty).await;
                    return;
                }
                result = fetch_schedule_with_retry_after(&url, &name, true) => result,
            };
            match outcome {
                Ok(schedule) => break Ok(schedule),
                Err((AirdatesError::RateLimited, retry_after)) => {
                    if let Some(&default_wait) = RATE_LIMIT_BACKOFF.get(attempt) {
                        let wait = retry_after.unwrap_or(default_wait);
                        attempt += 1;
                        send(UpNextMsg::RateLimited {
                            check,
                            attempt,
                            max: RATE_LIMIT_BACKOFF.len(),
                            wait_secs: wait.as_secs(),
                            n: n + 1,
                            total,
                        });
                        tokio::select! {
                            biased;
                            () = cancel.cancelled() => {
                                persist_cache(disk_cache, cache_path, cache_dirty).await;
                                return;
                            }
                            () = tokio::time::sleep(wait) => {}
                        }
                        continue;
                    }
                    persist_cache(disk_cache, cache_path, cache_dirty).await;
                    send(UpNextMsg::CheckedAll {
                        check,
                        message: "TVmaze rate limit · r resumes unchecked shows later",
                    });
                    return;
                }
                Err((error, _)) => break Err(error),
            }
        };
        if let Ok(schedule) = &result
            && let Some(cache) = disk_cache.as_mut()
        {
            cache.insert(&url, true, &name, schedule.as_ref(), Utc::now());
            cache_dirty = true;
        }
        send(UpNextMsg::Checked {
            check,
            row,
            result,
            n: n + 1,
            total,
        });
    }
    persist_cache(disk_cache, cache_path, cache_dirty).await;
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
        self.list.highlighted().unwrap_or(0)
    }

    fn highlighted_item(&self) -> Option<DisplayItem> {
        let items = self.library.display_items();
        items.get(self.highlighted()).copied()
    }

    fn highlighted_row(&self) -> Option<&ShowRow> {
        match self.highlighted_item()? {
            DisplayItem::Show(index) => self.library.rows.get(index),
            DisplayItem::OtherToggle { .. } => None,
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
        let target = prefer
            .and_then(|wanted| {
                items.iter().position(|item| match (item, wanted) {
                    (DisplayItem::Show(a), DisplayItem::Show(b)) => *a == b,
                    (DisplayItem::OtherToggle { .. }, DisplayItem::OtherToggle { .. }) => true,
                    _ => false,
                })
            })
            .unwrap_or_else(|| self.highlighted().min(items.len() - 1));
        self.list.reset(Some(target));
    }

    fn busy(&self) -> bool {
        self.checking.is_some() || self.current.is_some()
    }

    fn toggle_other(&mut self) {
        let items = self.library.display_items();
        let Some(expanded) = items.iter().find_map(|item| match item {
            DisplayItem::OtherToggle { expanded, .. } => Some(*expanded),
            DisplayItem::Show(_) => None,
        }) else {
            return;
        };
        let current = self.highlighted_item();
        let next = !expanded;
        self.library.other_expanded = Some(next);
        let prefer = if !next {
            match current {
                Some(DisplayItem::Show(i)) if !self.library.rows[i].is_primary() => {
                    Some(DisplayItem::OtherToggle {
                        count: 0,
                        expanded: false,
                    })
                }
                other => other,
            }
        } else {
            current
        };
        self.sync_highlight(prefer);
    }

    fn checked(
        &mut self,
        index: usize,
        result: Result<Option<ShowSchedule>, AirdatesError>,
        n: usize,
        total: usize,
    ) {
        let had_actionable = self.library.rows.iter().any(ShowRow::is_primary);
        let previous = self.highlighted_item();
        match result {
            Ok(schedule) => {
                let progress = schedule
                    .as_ref()
                    .and_then(|s| self.library.progress(&self.library.rows[index], s));
                self.library.rows[index].apply_schedule(schedule, progress);
                self.library.checked_any = true;
            }
            Err(error) => {
                let row = &mut self.library.rows[index];
                row.schedule = None;
                row.progress = None;
                row.outcome = None;
                row.submitted.clear();
                row.lookup_complete = false;
                row.note = error.to_string();
            }
        }
        let has_actionable = self.library.rows.iter().any(ShowRow::is_primary);
        if !had_actionable && has_actionable {
            // Jump to the top READY row as soon as the first actionable show appears.
            self.list.reset(Some(0));
        } else {
            self.sync_highlight(previous);
        }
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
            .filter(|(_, row)| row.is_ready())
            .map(|(i, _)| i);
        self.queue.extend(ready);
        if self.queue.is_empty() {
            self.status =
                "No unsearched ready episodes · r checks dates · Enter opens results".into();
            return;
        }
        self.single_search = false;
        self.start_next();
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
            DisplayItem::OtherToggle { .. } => {
                self.toggle_other();
                UpNextReply::Stay
            }
            DisplayItem::Show(index) => {
                let Some(row) = self.library.rows.get(index) else {
                    return UpNextReply::Stay;
                };
                self.library.cursor = display_index;
                self.library.selected_tokens = Some(row.tokens.clone());
                if let Some(outcome) = &row.outcome {
                    self.opened = true;
                    return UpNextReply::Open(Box::new(outcome.clone()));
                }
                if row.target().is_some() {
                    self.single_search = true;
                    self.queue.push_back(index);
                    self.start_next();
                } else {
                    self.status = terminal_text(&row.note);
                }
                UpNextReply::Stay
            }
        }
    }

    fn start_next(&mut self) {
        while let Some(index) = self.queue.pop_front() {
            let row = &self.library.rows[index];
            let Some(plan) = row.search_plan() else {
                continue;
            };
            let request = match plan {
                UpNextSearchPlan::Episode(Episode(season, number)) => {
                    let label = episode_label(&Episode(season.clone(), number.clone()));
                    // Release titles name at most season 99 and episode 999, so a
                    // coordinate beyond u32 saturates to a target no listing matches,
                    // as the oracle's unbounded one matches none: the search still
                    // runs and lands a completed, empty exact result.
                    let coordinate =
                        |n: &Magnitude| u32::try_from(n.as_biguint()).unwrap_or(u32::MAX);
                    let (season, episode) = (coordinate(&season), coordinate(&number));
                    SearchRequest {
                        query: format!("{} {label}", row.name),
                        episode_target: Some(EpisodeTarget {
                            series: row.tokens.clone(),
                            season,
                            episode,
                        }),
                        ..self.search.request().clone()
                    }
                }
                UpNextSearchPlan::Season { season, .. } => SearchRequest {
                    query: format!("{} S{season:02}", row.name),
                    episode_target: None,
                    ..self.search.request().clone()
                },
            };
            self.current = Some(index);
            self.search.start(request);
            self.progressed();
            return;
        }
        self.current = None;
        self.single_search = false;
        self.status = "Search complete · Enter opens a show's results".into();
    }

    fn active_search_progress(&self) -> Option<String> {
        let state = self.search.searching()?;
        Some(match state.targets() {
            Some(targets) if targets > 0 => {
                format!("searching {}/{targets} indexers…", state.answered())
            }
            _ => "searching…".to_owned(),
        })
    }

    fn progressed(&mut self) {
        let Some(state) = self.search.searching() else {
            return;
        };
        let progress = match state.targets() {
            Some(targets) if targets > 0 => format!("{}/{targets} indexers", state.answered()),
            _ => "finding indexers".to_owned(),
        };
        self.status = if self.queue.is_empty() {
            format!(
                "{} · {progress} · Esc cancels",
                terminal_text(&state.request.query),
            )
        } else {
            format!(
                "{} · {progress} · {} queued · Esc cancels",
                terminal_text(&state.request.query),
                self.queue.len()
            )
        };
    }

    fn search_message(
        &mut self,
        message: SearchMessage,
        can_open: bool,
    ) -> Option<Box<SearchOutcome>> {
        match self.search.handle(message) {
            Some(SearchUpdate::Progressed) => self.progressed(),
            Some(SearchUpdate::Landed { .. }) => {
                let index = self.current?;
                let previous = self.highlighted_item();
                let single_search = self.single_search;
                let row = &mut self.library.rows[index];
                let outstanding = row.outstanding_ready_episodes();
                let summary = format_ready_summary(&outstanding).unwrap_or_default();
                let is_season = matches!(row.search_plan(), Some(UpNextSearchPlan::Season { .. }));
                let mut auto_open = None;
                let mut empty_query = None;
                if let Some(outcome) = self.search.outcome() {
                    let outcome =
                        outcome.with_schedule(row.schedule.clone(), outcome.airdates_failed);
                    row.note = if is_season {
                        format!("{summary} · {} listings (season)", outcome.len())
                    } else {
                        format!("{summary} · {} exact listings", outcome.len())
                    };
                    if !outcome.failures.is_empty() {
                        row.note += &format!(" · {} indexer(s) failed", outcome.failures.len());
                    }
                    if single_search && outcome.is_empty() {
                        empty_query = Some(outcome.request.query.clone());
                    } else if single_search && can_open {
                        auto_open = Some(Box::new(outcome.clone()));
                    }
                    row.outcome = Some(outcome);
                }
                if single_search {
                    self.current = None;
                    self.single_search = false;
                    self.library.selected_tokens = Some(self.library.rows[index].tokens.clone());
                    if auto_open.is_some() {
                        self.opened = true;
                        return auto_open;
                    }
                    self.sync_highlight(Some(DisplayItem::Show(index)));
                    self.status = if let Some(query) = empty_query {
                        format!(
                            "{} · 0 listings · Enter opens empty results",
                            terminal_text(&query)
                        )
                    } else {
                        "Search complete · Enter opens a show's results".into()
                    };
                } else {
                    self.sync_highlight(previous);
                    self.start_next();
                }
            }
            Some(SearchUpdate::Failed { .. }) => {
                let index = self.current?;
                let single_search = self.single_search;
                let error = self
                    .search
                    .failed()
                    .map(|f| f.error.clone())
                    .unwrap_or_default();
                let row = &mut self.library.rows[index];
                let outstanding = row.outstanding_ready_episodes();
                let label = format_ready_summary(&outstanding).unwrap_or_default();
                row.note = format!("{label} · {error}");
                if single_search {
                    let name = row.name.clone();
                    self.current = None;
                    self.single_search = false;
                    self.sync_highlight(Some(DisplayItem::Show(index)));
                    self.status = format!("{} · {}", terminal_text(&name), terminal_text(&error));
                } else {
                    self.start_next();
                }
            }
            Some(SearchUpdate::AirdatesLanded) | None => {}
        }
        None
    }

    fn back(&mut self) -> UpNextReply {
        if let Some(check) = self.checking.take() {
            check.cancel.cancel();
            self.status = "Schedule check cancelled · r resumes".into();
        } else if self.current.is_some() {
            self.queue.clear();
            self.search.cancel();
            self.current = None;
            self.single_search = false;
            self.status = "Search cancelled · completed results kept".into();
        } else {
            self.remember_cursor();
            return UpNextReply::Close;
        }
        UpNextReply::Stay
    }

    // ── drawing ─────────────────────────────────────────────────────

    fn hints_line(&self, items: &[DisplayItem]) -> Line<'static> {
        let mut hints: Vec<(&'static str, &'static str)> = vec![("r", "check dates")];
        if self.library.checked_any {
            hints.push(("R", "refresh"));
        }
        hints.push(("a", "search all ready"));
        hints.push(("↵", "open"));
        hints.push(("i", "dates"));
        if let Some(expanded) = items.iter().find_map(|item| match item {
            DisplayItem::OtherToggle { expanded, .. } => Some(*expanded),
            DisplayItem::Show(_) => None,
        }) {
            hints.push((
                "z",
                if expanded {
                    "collapse other"
                } else {
                    "expand other"
                },
            ));
        }
        hints.push(("esc", "back"));
        key_hints(hints)
    }

    fn describe_item(&self, item: DisplayItem) -> Line<'static> {
        match item {
            DisplayItem::Show(i) => {
                let searching = (self.current == Some(i))
                    .then(|| self.active_search_progress())
                    .flatten();
                self.library.rows[i].describe(searching.as_deref())
            }
            DisplayItem::OtherToggle { count, expanded } => {
                let arrow = if expanded { "▾" } else { "▸" };
                let action = if expanded { "collapse" } else { "expand" };
                Line::from(vec![
                    Span::styled(
                        format!("{arrow} Caught up / ended / other ({count}) · "),
                        MUTED,
                    ),
                    Span::styled("z", BOLD),
                    Span::styled(format!(" {action}"), MUTED),
                ])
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
        let status = wrap_content(&Line::raw(terminal_text(&self.status)), cells);
        let hints = wrap_content(&self.hints_line(&items), cells);
        let list_rows = usize::from(content.height).saturating_sub(1 + status.len() + hints.len());
        let wrap = |w: usize| -> Vec<Vec<Line<'static>>> {
            items
                .iter()
                .map(|&item| wrap_content(&self.describe_item(item), w.max(1)))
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
        band(&[Line::styled("Up Next", BOLD)], &mut y);
        band(&layout.status, &mut y);
        let list = Rect {
            y,
            height: rows(layout.list_rows),
            ..area
        }
        .intersection(area);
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
