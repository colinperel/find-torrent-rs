//! The keyboard UI's records: local filters, requests, outcomes, rows and the
//! search session's state. No terminal, no network.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::airdates::{ShowSchedule, lookup_show};
use crate::client::{AllFailed, IndexerAnswer, MergedSearch};
use crate::formatting::{ellipsize, terminal_text};
use crate::models::{
    ContentKey, IndexerRef, InvalidToken, Magnitude, ParsedRows, ProtocolFilter, Release,
    ReleaseProtocol, SortOrder, nonnegative_int, size_to_bytes_with,
};
use crate::python::python_strip;
use crate::results::{Filters, LaunchFilters, ListingFacts, Suspicion};
use crate::search::{ScheduleStatus, SearchIssues, SearchStatus};
use crate::titles::{
    EncodeIdentity, EpisodeTarget, QualitySpans, TitleYear, query_kind, query_season,
};
use crate::tui::presentation::AnalyzedTitle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableSort {
    Ranked(SortOrder),
    Season,
}

pub const SORT_CYCLE: [TableSort; 5] = [
    TableSort::Ranked(SortOrder::Quality),
    TableSort::Ranked(SortOrder::Seeders),
    TableSort::Ranked(SortOrder::Newest),
    TableSort::Ranked(SortOrder::Largest),
    TableSort::Season,
];
/// Widen first: `p` from the default reaches `any` in one press, which is what
/// the zero-results pane recommends and by far the commonest reason to press it.
pub const PROTOCOL_CYCLE: [ProtocolFilter; 3] = [
    ProtocolFilter::Torrent,
    ProtocolFilter::Any,
    ProtocolFilter::Usenet,
];

/// Next member, wrapping to the first if absent. An empty cycle leaves the value alone.
pub fn cycle_next<T: Copy + PartialEq>(current: T, cycle: &[T]) -> T {
    match cycle.iter().position(|member| *member == current) {
        Some(at) => cycle[(at + 1) % cycle.len()],
        None => cycle.first().copied().unwrap_or(current),
    }
}

// ── local filters ────────────────────────────────────────────────────

/// Applied filters and the preferences needed to resolve future requests.
/// Editable drafts live in Controls; rows borrow only the applied values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiFilters {
    pub effective: Filters,
    /// Hide owned releases by default; `l` reveals them.
    pub hide_in_library: bool,
    /// Follow the query season by default; `t` shows every season.
    pub season_only: bool,
    /// Explicit choices survive changes of query or protocol.
    pub kind_explicit: bool,
    /// An explicit sort also disables automatic English-first ranking.
    pub sort_explicit: bool,
    pub season_sort: bool,
}

impl TuiFilters {
    /// Start with search preferences. Call [`Self::derive_automatic`]
    /// to resolve them for a particular search or browse request.
    pub fn new(
        protocol_filter: ProtocolFilter,
        sort_order: SortOrder,
        min_seeders: Magnitude,
        max_size_bytes: Option<Magnitude>,
    ) -> Self {
        Self {
            effective: Filters {
                protocol_filter,
                sort_order,
                min_seeders,
                max_size_bytes,
                english_only: true,
                prefer_english: true,
                ..Filters::default()
            },
            hide_in_library: true,
            season_only: true,
            kind_explicit: false,
            sort_explicit: false,
            season_sort: false,
        }
    }

    pub fn from_launch(launch: &LaunchFilters, kind_explicit: bool) -> Self {
        Self {
            effective: launch.filters.clone(),
            hide_in_library: launch.hide_in_library,
            season_only: launch.season_only,
            kind_explicit,
            sort_explicit: launch.sort_explicit,
            season_sort: false,
        }
    }

    /// Only the fullscreen automatic quality sort prefers a matching title and year.
    pub(crate) fn preferred_title(&self, request: &SearchRequest) -> Option<TitleYear> {
        if self.sort_explicit
            || self.effective.sort_order != SortOrder::Quality
            || request.browse
            || request.episode_target.is_some()
        {
            return None;
        }
        TitleYear::query(&request.query)
    }

    pub fn table_sort(&self) -> TableSort {
        if self.season_sort {
            TableSort::Season
        } else {
            TableSort::Ranked(self.effective.sort_order)
        }
    }

    pub fn choose_sort(&mut self, sort: TableSort, browse: bool) {
        match sort {
            TableSort::Ranked(value) => self.set_sort(Some(value), browse),
            TableSort::Season => {
                self.set_sort(Some(SortOrder::Quality), browse);
                self.season_sort = true;
            }
        }
    }

    /// Choosing even the current sort overrides automatic ranking.
    pub fn set_sort(&mut self, chosen: Option<SortOrder>, browse: bool) {
        self.season_sort = false;
        self.sort_explicit = chosen.is_some();
        self.effective.resolve_sort(chosen, browse);
    }

    /// Update only defaults: explicit choices stay put across requests and protocols.
    pub fn derive_automatic(&mut self, request: &SearchRequest) {
        if !self.kind_explicit {
            self.effective.kind = query_kind(&request.query);
        }
        self.effective.season = if self.season_only {
            query_season(&request.query)
        } else {
            None
        };
        self.effective.resolve_sort(
            self.sort_explicit.then_some(self.effective.sort_order),
            request.browse,
        );
    }

    /// Copy every local filter but the season one, which follows the query.
    fn copy_mode_fields(&mut self, source: &Self) {
        let season_only = self.season_only;
        *self = source.clone();
        self.season_only = season_only;
    }
}

/// Search and browse each keep their own last local filters.
///
/// In memory, for the session only. A mode entered for the first time starts
/// from the filters the session started with.
#[derive(Debug, Clone)]
pub struct ModeFilters {
    live: TuiFilters,
    initial: TuiFilters,
    /// Saved filters for search (`[0]`) and browse (`[1]`).
    saved: [Option<TuiFilters>; 2],
    browse: bool,
}

impl ModeFilters {
    pub fn new(filters: TuiFilters, browse: bool) -> Self {
        Self {
            initial: filters.clone(),
            live: filters,
            saved: [None, None],
            browse,
        }
    }

    pub fn live(&self) -> &TuiFilters {
        &self.live
    }

    pub fn live_mut(&mut self) -> &mut TuiFilters {
        &mut self.live
    }

    /// Whether a local preference differs, ignoring automatic kind and sort.
    pub fn is_modified(&self) -> bool {
        let (live, initial) = (&self.live, &self.initial);
        let (f, start) = (&live.effective, &initial.effective);
        live.season_only != initial.season_only
            || live.hide_in_library != initial.hide_in_library
            || live.season_sort != initial.season_sort
            || live.sort_explicit != initial.sort_explicit
            || live.kind_explicit != initial.kind_explicit
            || (live.sort_explicit && f.sort_order != start.sort_order)
            || (live.kind_explicit && f.kind != start.kind)
            || f.protocol_filter != start.protocol_filter
            || f.min_seeders != start.min_seeders
            || f.max_size_bytes != start.max_size_bytes
            || f.hide_suspect != start.hide_suspect
            || f.english_only != start.english_only
            || f.resolution != start.resolution
            || f.title_contains != start.title_contains
    }

    /// Restore launch filters in this mode, leaving the other mode alone.
    pub fn reset(&mut self) -> bool {
        let changed = self.live != self.initial;
        self.live = self.initial.clone();
        changed
    }

    /// Enter `browse` (or search) mode. True when the filters changed hands.
    pub fn switch(&mut self, browse: bool) -> bool {
        if browse == self.browse {
            return false;
        }
        self.saved[usize::from(self.browse)] = Some(self.live.clone());
        let source = self.saved[usize::from(browse)]
            .clone()
            .unwrap_or_else(|| self.initial.clone());
        self.live.copy_mode_fields(&source);
        self.browse = browse;
        true
    }
}

pub fn parse_min_seeders_text(value: &str) -> Result<Magnitude, String> {
    match python_strip(value) {
        "" => nonnegative_int("0"),
        value => nonnegative_int(value),
    }
}

pub fn parse_size_text(value: &str) -> Result<Option<Magnitude>, String> {
    match python_strip(value) {
        "" => Ok(None),
        value => size_to_bytes_with(value, InvalidToken::Redact).map(Some),
    }
}

// ── requests and outcomes ────────────────────────────────────────────

/// The network-side inputs: changing any of these re-runs the search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    pub query: String,
    pub browse: bool,
    pub indexer: Option<String>,
    pub categories: Option<Vec<Magnitude>>,
    /// Up Next's exact episode: other listings are dropped as they land.
    pub episode_target: Option<EpisodeTarget>,
}

impl SearchRequest {
    pub fn new(
        query: impl Into<String>,
        browse: bool,
        indexer: Option<String>,
        categories: Option<Vec<Magnitude>>,
    ) -> Self {
        Self {
            query: query.into(),
            browse,
            indexer,
            categories,
            episode_target: None,
        }
    }

    pub fn browse_heading(&self) -> Option<String> {
        if !self.browse {
            return None;
        }
        match self.categories.as_deref() {
            Some(ids) if !ids.is_empty() => Some(format!(
                "Browsing · {}",
                crate::models::categories_label(ids)
            )),
            _ => Some("Browsing · All categories".into()),
        }
    }

    pub fn label(&self) -> String {
        if let Some(heading) = self.browse_heading() {
            return heading;
        }
        format!("“{}”", ellipsize(&terminal_text(&self.query), 60))
    }
}

/// One received listing's identity: the oracle compares release objects
/// (`is`), so equal-valued listings from different replies stay distinct and
/// a listing keeps its identity across re-merges of a streaming search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReleaseId(u64);

impl ReleaseId {
    pub(crate) fn fresh(count: usize) -> impl Iterator<Item = Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let start = NEXT.fetch_add(count as u64, Ordering::Relaxed);
        (start..start + count as u64).map(Self)
    }
}

/// Sibling caches for the worker's immutable raw evidence and display data.
/// Only share the raw tokenization; sanitizing a title can change offsets.
#[derive(Debug)]
pub struct ListingAnalysis {
    pub(super) facts: ListingFacts,
    pub(super) display: AnalyzedTitle,
}

impl ListingAnalysis {
    pub(super) fn new(raw: &str) -> Self {
        let spans = QualitySpans::parse(raw);
        let facts = ListingFacts::from_tokens(raw, &spans.tokens);
        let display = AnalyzedTitle::from_spans(raw, spans, facts.labels());
        Self { facts, display }
    }
}

/// One received listing. The release is shared, never copied, by every
/// snapshot and row that shows it.
#[derive(Debug, Clone)]
pub struct Listing {
    pub id: ReleaseId,
    pub release: Arc<Release>,
    pub analysis: Arc<ListingAnalysis>,
}

/// One reply's listings, in reply order.
pub type Batch = Arc<[Listing]>;

fn batch(releases: Vec<Release>, cancelled: impl Fn() -> bool) -> Option<Batch> {
    let ids = ReleaseId::fresh(releases.len());
    releases
        .into_iter()
        .zip(ids)
        .map(|(release, id)| {
            (!cancelled()).then(|| Listing {
                id,
                analysis: Arc::new(ListingAnalysis::new(&release.title)),
                release: Arc::new(release),
            })
        })
        .collect()
}

/// One reply ready for the foreground merge. The client answer retains only
/// metadata; each retained release and its analysis live together in `batch`.
pub struct AnalyzedAnswer {
    pub(super) metadata: IndexerAnswer,
    pub(super) batch: Batch,
    pub(super) other_episodes: usize,
    pub(super) show: Option<String>,
}

impl AnalyzedAnswer {
    /// Synchronous CPU work. Stop between listings and never publish part of a reply.
    pub fn prepare(
        mut answer: IndexerAnswer,
        target: Option<&EpisodeTarget>,
        lookup_query: Option<&str>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        let received = answer.releases.len();
        if let Some(target) = target {
            answer
                .releases
                .retain(|release| !cancelled() && target.matches(&release.title));
        }
        if cancelled() {
            return None;
        }
        let other_episodes = received - answer.releases.len();
        let show = lookup_query.and_then(|query| lookup_show(query, &answer.releases));
        let batch = batch(std::mem::take(&mut answer.releases), cancelled)?;
        Some(Self {
            metadata: answer,
            batch,
            other_episodes,
            show,
        })
    }
}

/// A search's response: cheap to clone, so a paint can snapshot it.
#[derive(Clone)]
pub struct SearchOutcome {
    pub request: SearchRequest,
    /// The non-empty replies, in target order.
    batches: Arc<[Batch]>,
    pub matched_indexers: Option<Arc<[IndexerRef]>>,
    pub status: SearchStatus,
    pub target_count: usize,
    pub other_episodes: usize,
}

impl SearchOutcome {
    /// An outcome whose listings get fresh identities.
    pub fn new(
        request: SearchRequest,
        releases: Vec<Release>,
        matched_indexers: Option<Vec<IndexerRef>>,
    ) -> Self {
        let batches = if releases.is_empty() {
            Arc::from([])
        } else {
            Arc::from([batch(releases, || false).expect("not cancellable")])
        };
        Self {
            request,
            batches,
            matched_indexers: matched_indexers.map(Arc::from),
            status: SearchStatus::default(),
            target_count: 0,
            other_episodes: 0,
        }
    }

    pub fn schedule(&self) -> Option<&ShowSchedule> {
        self.status.schedule.available()
    }

    /// Every listing, in target order.
    pub fn listings(&self) -> impl Iterator<Item = &Listing> + '_ {
        self.batches.iter().flat_map(|batch| batch.iter())
    }

    #[cfg(test)]
    pub fn releases(&self) -> impl Iterator<Item = &Release> + '_ {
        self.listings().map(|listing| &*listing.release)
    }

    pub fn len(&self) -> usize {
        self.batches.iter().map(|batch| batch.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    /// The same listings (same identities) under another request's outcome.
    pub(crate) fn same_listings(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.batches, &other.batches)
    }
}

impl fmt::Debug for SearchOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchOutcome")
            .field("request", &self.request)
            .field("releases", &self.len())
            .field("failures", &self.status.indexers.failures.len())
            .field("schedule", &self.schedule().map(ShowSchedule::name))
            .field("airdates_failed", &self.status.schedule.failure().is_some())
            .finish_non_exhaustive()
    }
}

/// A streaming search's answers, merged in target order.
///
/// The client's [`MergedSearch`] orders the replies (its answers keep only
/// their indexer, error and skip count here); each reply's listings move
/// into a shared `Batch` once, so a reply costs one pointer per earlier
/// non-empty reply and an empty or failed reply leaves the snapshot as is.
#[derive(Clone)]
pub struct StreamedSearch {
    merged: MergedSearch,
    /// Whether each of `merged.answers` carried listings.
    listed: Vec<bool>,
    batches: Arc<[Batch]>,
    pub(super) issues: SearchIssues,
}

impl StreamedSearch {
    pub fn new(indexers: Vec<IndexerRef>) -> Self {
        Self {
            merged: MergedSearch::new(indexers),
            listed: Vec::new(),
            batches: Arc::from([]),
            issues: SearchIssues::default(),
        }
    }

    pub fn indexers(&self) -> &[IndexerRef] {
        &self.merged.indexers
    }

    pub fn answered(&self) -> usize {
        self.merged.answers.len()
    }

    /// Whether any reply so far carried a listing.
    pub fn has_releases(&self) -> bool {
        !self.batches.is_empty()
    }

    #[cfg(test)]
    pub fn batches(&self) -> &Arc<[Batch]> {
        &self.batches
    }

    /// The search's error, only when every indexer failed.
    pub fn all_failed(&self) -> Option<AllFailed> {
        self.merged.all_failed()
    }

    /// Insert `answer` at its target-order position.
    pub fn add(&mut self, answer: AnalyzedAnswer) {
        let changes_issues = answer.metadata.error.is_some() || answer.metadata.skipped != 0;
        let at = self.merged.add(answer.metadata);
        self.listed.insert(at, !answer.batch.is_empty());
        if changes_issues {
            self.issues = SearchIssues::from_answers(&self.merged, self.issues.skipped_indexers);
        }
        if answer.batch.is_empty() {
            return;
        }
        let at = self.listed[..at].iter().filter(|&&listed| listed).count();
        let mut batches = Vec::with_capacity(self.batches.len() + 1);
        batches.extend_from_slice(&self.batches[..at]);
        batches.push(answer.batch);
        batches.extend_from_slice(&self.batches[at..]);
        self.batches = batches.into();
    }
}

// ── the search session ───────────────────────────────────────────────
//
// Exactly one of these is current. Rows on screen come from `outcome`, which
// only Loaded and a Searching with answers have; a Searching or Failed keeps
// the Loaded it replaced as `previous`, which is what Esc restores.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPhase {
    Resolving,
    Searching,
}

/// No search has landed: the splash. `request` is what the controls show
/// (the launch arguments, or a cancelled first search).
#[derive(Debug, Clone)]
pub struct Idle {
    pub request: SearchRequest,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub outcome: SearchOutcome,
    /// The search that produced it, so a late TVmaze answer lands only here.
    pub generation: u64,
    /// True when opened from Up Next, so Esc returns there and cancelling or
    /// dismissing a later search restores this origin alongside the rows.
    pub from_up_next: bool,
}

/// A search in flight; its answers fold into `merged` as they land.
///
/// `merged` is `None` until the target indexers are known. `since` is when the
/// search started, `phase_started` when the current phase did.
#[derive(Clone)]
pub struct Searching {
    pub request: SearchRequest,
    pub generation: u64,
    pub phase: SearchPhase,
    pub since: Instant,
    pub phase_started: Instant,
    pub previous: Option<Loaded>,
    pub merged: Option<StreamedSearch>,
    pub matched_indexers: Option<Arc<[IndexerRef]>>,
    pub schedule: ScheduleStatus,
    pub other_episodes: usize,
}

impl Searching {
    pub fn answered(&self) -> usize {
        self.merged.as_ref().map_or(0, StreamedSearch::answered)
    }

    pub fn targets(&self) -> Option<usize> {
        self.merged.as_ref().map(|merged| merged.indexers().len())
    }

    /// What has landed so far, ranked like a finished search; `None` before
    /// the first answer.
    pub fn outcome(&self) -> Option<SearchOutcome> {
        let merged = self.merged.as_ref().filter(|m| m.answered() > 0)?;
        Some(SearchOutcome {
            request: self.request.clone(),
            batches: merged.batches.clone(),
            matched_indexers: self.matched_indexers.clone(),
            status: SearchStatus {
                indexers: merged.issues.clone(),
                schedule: self.schedule.clone(),
            },
            target_count: merged.indexers().len(),
            other_episodes: self.other_episodes,
        })
    }

    pub(crate) fn targets_known(&mut self, targets: ParsedRows<IndexerRef>, now: Instant) {
        if self.phase == SearchPhase::Resolving {
            self.phase_started = now;
        }
        self.phase = SearchPhase::Searching;
        if self.request.indexer.is_some() {
            self.matched_indexers = Some(targets.rows.as_slice().into());
        }
        let mut merged = StreamedSearch::new(targets.rows);
        merged.issues.skipped_indexers = targets.skipped;
        self.merged = Some(merged);
    }
}

impl fmt::Debug for Searching {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Searching")
            .field("request", &self.request)
            .field("generation", &self.generation)
            .field("phase", &self.phase)
            .field("answered", &self.answered())
            .field("targets", &self.targets())
            .finish_non_exhaustive()
    }
}

/// Every indexer failed, or the target lookup did. Shown as the error pane;
/// `request` is what `r` retries.
#[derive(Debug, Clone)]
pub struct Failed {
    pub request: SearchRequest,
    pub error: String,
    pub previous: Option<Loaded>,
}

#[derive(Debug, Clone)]
pub enum SessionState {
    Idle(Idle),
    Loaded(Loaded),
    Searching(Searching),
    Failed(Failed),
}

impl SessionState {
    /// The request the controls show: pending, failed, or applied.
    pub fn request(&self) -> &SearchRequest {
        match self {
            Self::Idle(state) => &state.request,
            Self::Loaded(state) => &state.outcome.request,
            Self::Searching(state) => &state.request,
            Self::Failed(state) => &state.request,
        }
    }

    /// The response whose rows are on screen (partial while searching).
    pub fn outcome(&self) -> Option<SearchOutcome> {
        match self {
            Self::Loaded(state) => Some(state.outcome.clone()),
            Self::Searching(state) => state.outcome(),
            Self::Idle(_) | Self::Failed(_) => None,
        }
    }

    /// What Esc restores from a pending or failed search.
    pub fn previous(&self) -> Option<&Loaded> {
        match self {
            Self::Searching(state) => state.previous.as_ref(),
            Self::Failed(state) => state.previous.as_ref(),
            Self::Idle(_) | Self::Loaded(_) => None,
        }
    }
}

// ── rows ─────────────────────────────────────────────────────────────

/// The exact listing and its content claims rather than a shared hash alone.
///
/// The content key distinguishes contradictory claims even for otherwise
/// identical listings. Confirmation still sends any shared target once.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ListingKey {
    pub protocol: ReleaseProtocol,
    pub indexer_id: Magnitude,
    pub guid: String,
    pub title: String,
    pub content: Option<ContentKey>,
}

// The GUID may be a tracker URL carrying a passkey.
impl fmt::Debug for ListingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListingKey")
            .field("protocol", &self.protocol)
            .field("indexer_id", &self.indexer_id)
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

/// `None` for a listing with no grab target: it can never be picked.
pub fn listing_key(release: &Release) -> Option<ListingKey> {
    let (indexer_id, guid) = release.grab_target()?;
    Some(ListingKey {
        protocol: release.protocol,
        indexer_id: indexer_id.clone(),
        guid: guid.to_owned(),
        title: release.title.clone(),
        content: release.content_key(),
    })
}

#[derive(Debug, Clone)]
pub struct ResultRow {
    /// The 1-based table number; folded alternates share their head's.
    pub position: usize,
    pub release: Arc<Release>,
    pub analysis: Arc<ListingAnalysis>,
    pub id: ReleaseId,
    pub selected: bool,
    /// Why the release looks fake; only shown rows (`x`) can carry one.
    pub suspect: Option<Suspicion>,
    pub group: Option<EncodeIdentity>,
    pub season: Option<crate::titles::SeasonKey>,
    pub group_extras: bool,
    pub group_size: usize,
    /// 0 for the head or a standalone row.
    pub alternate_number: usize,
    pub expanded: bool,
    /// Selected alternates hidden under this head.
    pub folded_picks: usize,
}

impl ResultRow {
    /// A standalone row with a fresh identity.
    #[cfg(test)]
    pub fn new(position: usize, release: Release) -> Self {
        Self {
            position,
            analysis: Arc::new(ListingAnalysis::new(&release.title)),
            release: Arc::new(release),
            id: ReleaseId::fresh(1).next().unwrap_or(ReleaseId(0)),
            selected: false,
            suspect: None,
            group: None,
            season: None,
            group_extras: false,
            group_size: 1,
            alternate_number: 0,
            expanded: false,
            folded_picks: 0,
        }
    }

    pub fn listing_key(&self) -> Option<ListingKey> {
        listing_key(&self.release)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(title: &str, indexer_id: u64) -> Release {
        let payload = serde_json::json!({
            "title": title, "indexer": "Fixture", "protocol": "torrent",
            "guid": format!("guid-{title}"), "indexerId": indexer_id, "seeders": 10,
        });
        Release::from_payload(&payload).expect("valid fixture release")
    }

    #[test]
    fn cycles_widen_protocol_first_and_restart_unknown_sort() {
        assert_eq!(
            cycle_next(ProtocolFilter::Torrent, &PROTOCOL_CYCLE),
            ProtocolFilter::Any
        );
        assert_eq!(
            cycle_next(ProtocolFilter::Usenet, &PROTOCOL_CYCLE),
            ProtocolFilter::Torrent
        );
        assert_eq!(
            cycle_next(TableSort::Ranked(SortOrder::Title), &SORT_CYCLE),
            TableSort::Ranked(SortOrder::Quality)
        );
        assert_eq!(
            cycle_next(TableSort::Ranked(SortOrder::Largest), &SORT_CYCLE),
            TableSort::Season
        );
    }

    // Oracle: test_reset_restores_launch_filters_only_in_the_current_mode.
    #[test]
    fn reset_restores_launch_filters_only_in_the_current_mode() {
        let launch = TuiFilters::new(
            ProtocolFilter::Torrent,
            SortOrder::Quality,
            12u64.into(),
            None,
        );
        let mut modes = ModeFilters::new(launch.clone(), false);
        modes.live_mut().effective.kind = crate::titles::KindFilter::Packs; // automatic, not a preference
        modes.live_mut().effective.sort_order = SortOrder::Newest;
        assert!(!modes.is_modified());
        modes.live_mut().effective.min_seeders = 3u64.into();
        assert!(modes.is_modified());
        assert!(modes.switch(true));
        let live = modes.live_mut();
        live.effective.sort_order = SortOrder::Title;
        live.sort_explicit = true;
        live.effective.hide_suspect = false;
        live.season_only = false;
        assert!(modes.is_modified() && modes.reset());
        assert_eq!(modes.live(), &launch);
        assert!(!modes.is_modified() && !modes.reset());
        assert!(modes.switch(false));
        assert_eq!(modes.live().effective.min_seeders, 3u64.into());
        assert!(modes.is_modified());
        assert!(modes.reset() && modes.live() == &launch);
    }

    #[test]
    fn switch_keeps_the_season_filter_with_the_query() {
        let launch = TuiFilters::new(
            ProtocolFilter::Torrent,
            SortOrder::Quality,
            5u64.into(),
            None,
        );
        let mut modes = ModeFilters::new(launch, false);
        modes.live_mut().season_only = false;
        modes.live_mut().effective.title_contains = "search".into();
        assert!(modes.switch(true) && !modes.switch(true));
        assert!(!modes.live().season_only && modes.live().effective.title_contains.is_empty());
        modes.live_mut().effective.title_contains = "browse".into();
        assert!(modes.switch(false));
        assert_eq!(modes.live().effective.title_contains, "search");
    }

    #[test]
    fn numeric_drafts_validate_like_the_launch_flags() {
        assert_eq!(parse_min_seeders_text("  "), Ok(0u64.into()));
        assert_eq!(parse_min_seeders_text(" 7 "), Ok(7u64.into()));
        assert!(parse_min_seeders_text("-1").is_err() && parse_min_seeders_text("x").is_err());
        assert_eq!(parse_size_text(""), Ok(None));
        assert_eq!(parse_size_text(" 1 "), Ok(Some((1u64 << 30).into())));
        assert!(parse_size_text("1 parsec").is_err() && parse_size_text("700MiB").is_ok());
    }

    #[test]
    fn request_label_names_browse_or_quotes_the_safe_query() {
        let browse = SearchRequest::new("", true, None, Some(vec![2000u64.into()]));
        assert_eq!(browse.label(), "Browsing · Movies (2000)");
        let all_browse = SearchRequest::new("", true, None, None);
        assert_eq!(all_browse.label(), "Browsing · All categories");
        let custom_browse = SearchRequest::new("", true, None, Some(vec![2040u64.into()]));
        assert_eq!(custom_browse.label(), "Browsing · cat 2040");
        let search = SearchRequest::new("dune\x07 part", false, None, None);
        assert_eq!(search.label(), "“dune part”");
        let long = SearchRequest::new("x".repeat(80), false, None, None);
        assert_eq!(long.label(), format!("“{}…”", "x".repeat(59)));
    }

    #[test]
    fn streamed_answers_merge_in_target_order_and_keep_identities() {
        let indexers: Vec<IndexerRef> = (1..=4u64)
            .map(|id| IndexerRef {
                indexer_id: id.into(),
                name: format!("Fixture {id}"),
                enabled: true,
            })
            .collect();
        let answer = |i: usize, titles: &[&str]| IndexerAnswer {
            indexer: indexers[i].clone(),
            releases: titles.iter().map(|t| release(t, i as u64 + 1)).collect(),
            error: None,
            skipped: 1,
        };
        let analyze = |reply| AnalyzedAnswer::prepare(reply, None, None, || false).unwrap();
        let mut merged = StreamedSearch::new(indexers.clone());
        merged.add(analyze(answer(3, &["D1"])));
        let d = merged.batches()[0].clone();
        merged.add(analyze(answer(0, &["A1", "A2"])));
        let a = merged.batches()[0].clone();
        let landed = merged.batches().clone();
        // An empty or failed reply leaves the snapshot itself untouched.
        let mut failed = answer(1, &[]);
        failed.error = Some(crate::client::ProviderError::invalid_data("boom".into()));
        merged.add(analyze(failed));
        assert!(Arc::ptr_eq(merged.batches(), &landed));
        // A reply landing between others shares, never copies, both sides.
        merged.add(analyze(answer(2, &["C1"])));
        let batches = merged.batches();
        assert!(Arc::ptr_eq(&batches[0], &a) && Arc::ptr_eq(&batches[2], &d));
        let outcome = |merged: &StreamedSearch| SearchOutcome {
            batches: merged.batches().clone(),
            ..SearchOutcome::new(SearchRequest::new("", false, None, None), Vec::new(), None)
        };
        let snapshot = outcome(&merged);
        let titles: Vec<_> = snapshot.releases().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["A1", "A2", "C1", "D1"]);
        let last = snapshot.listings().last().unwrap_or_else(|| unreachable!());
        assert!(last.id == d[0].id && Arc::ptr_eq(&last.release, &d[0].release));
        assert!(snapshot.same_listings(&outcome(&merged)));
        assert_eq!(merged.answered(), 4);
        assert_eq!(merged.issues.skipped_releases, 4);
        assert_eq!(merged.issues.failures.len(), 1);
        assert_eq!(
            merged.issues.failures[0].error.kind,
            crate::client::ProviderFailure::InvalidData
        );
        assert!(merged.all_failed().is_none());
    }

    #[test]
    fn listing_key_needs_a_target_and_keeps_conflicting_claims_apart() {
        let mut first = release("Fixture Film 2024 1080p", 1);
        first.info_hash = Some("a".repeat(40));
        first.magnet_url = Some(format!("magnet:?xt=urn:btih:{}", "b".repeat(40)));
        let mut second = first.clone();
        second.info_hash = Some("c".repeat(40));
        assert!(listing_key(&first).is_some());
        assert_ne!(listing_key(&first), listing_key(&second));
        first.guid = None;
        assert!(listing_key(&first).is_none());
        assert!(!format!("{:?}", listing_key(&second)).contains("guid-"));
    }
}
