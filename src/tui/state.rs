//! The keyboard UI's records: local filters, requests, outcomes, rows and the
//! search session's state. No terminal, no network.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::airdates::ShowSchedule;
use crate::client::{IndexerAnswer, MergedSearch};
use crate::formatting::{ellipsize, terminal_text};
use crate::models::{
    ContentKey, IndexerRef, Magnitude, ParsedRows, ProtocolFilter, Release, ReleaseProtocol,
    SortOrder, nonnegative_int, size_to_bytes,
};
use crate::python::python_strip;
use crate::results::{LaunchFilters, Suspicion};
use crate::titles::{EncodeIdentity, EpisodeTarget, KindFilter};

pub const SORT_CYCLE: [SortOrder; 4] = [
    SortOrder::Quality,
    SortOrder::Seeders,
    SortOrder::Newest,
    SortOrder::Largest,
];
/// Widen first: `p` from the default reaches `any` in one press, which is what
/// the zero-results pane recommends and by far the commonest reason to press it.
pub const PROTOCOL_CYCLE: [ProtocolFilter; 3] = [
    ProtocolFilter::Torrent,
    ProtocolFilter::Any,
    ProtocolFilter::Usenet,
];

/// Next member of `cycle` after `current`; the first when it is absent.
pub fn cycle_next<T: Copy + PartialEq>(current: T, cycle: &[T]) -> T {
    match cycle.iter().position(|member| *member == current) {
        Some(at) => cycle[(at + 1) % cycle.len()],
        None => cycle[0],
    }
}

// ── local filters ────────────────────────────────────────────────────

/// The local filters: re-applied to the cached response, never a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiFilters {
    pub protocol_filter: ProtocolFilter,
    pub sort_order: SortOrder,
    pub min_seeders: Magnitude,
    pub max_size_bytes: Option<Magnitude>,
    /// On by default: releases already in the library are rarely wanted
    /// again; `l` shows them, and the summary counts what it hides.
    pub hide_in_library: bool,
    /// On by default: likely fakes hide real releases; `x` shows them.
    pub hide_suspect: bool,
    pub english_only: bool,
    pub kind: KindFilter,
    pub kind_explicit: bool,
    pub resolution: BTreeSet<String>,
    pub title_contains: String,
    /// On by default: `t` turns the query's-season filter off.
    pub season_only: bool,
    /// True once the sort was chosen (`--sort`, `s`, the dropdown): an
    /// explicit sort is never replaced by the mode's or protocol's default.
    pub sort_explicit: bool,
}

impl TuiFilters {
    /// The oracle's constructor defaults for everything but the four
    /// positional fields.
    pub fn new(
        protocol_filter: ProtocolFilter,
        sort_order: SortOrder,
        min_seeders: Magnitude,
        max_size_bytes: Option<Magnitude>,
    ) -> Self {
        Self {
            protocol_filter,
            sort_order,
            min_seeders,
            max_size_bytes,
            hide_in_library: true,
            hide_suspect: true,
            english_only: true,
            kind: KindFilter::All,
            kind_explicit: false,
            resolution: BTreeSet::new(),
            title_contains: String::new(),
            season_only: true,
            sort_explicit: false,
        }
    }

    /// The launch filters as the TUI starts them (`LaunchFilters::resolve`
    /// with `tui = true` already defaults English-only on).
    pub fn from_launch(launch: &LaunchFilters, kind_explicit: bool) -> Self {
        let f = &launch.filters;
        Self {
            protocol_filter: f.protocol_filter,
            sort_order: f.sort_order,
            min_seeders: f.min_seeders.clone(),
            max_size_bytes: f.max_size_bytes.clone(),
            hide_in_library: launch.hide_in_library,
            hide_suspect: f.hide_suspect,
            english_only: f.english_only,
            kind: f.kind,
            kind_explicit,
            resolution: f.resolution.clone(),
            title_contains: f.title_contains.clone(),
            season_only: launch.season_only,
            sort_explicit: launch.sort_explicit,
        }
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

    pub fn browse(&self) -> bool {
        self.browse
    }

    /// Whether a local preference differs, ignoring automatic kind and sort.
    pub fn is_modified(&self) -> bool {
        let (live, initial) = (&self.live, &self.initial);
        live.season_only != initial.season_only
            || live.protocol_filter != initial.protocol_filter
            || (live.sort_explicit && live.sort_order != initial.sort_order)
            || live.sort_explicit != initial.sort_explicit
            || live.min_seeders != initial.min_seeders
            || live.max_size_bytes != initial.max_size_bytes
            || live.hide_in_library != initial.hide_in_library
            || live.hide_suspect != initial.hide_suspect
            || live.english_only != initial.english_only
            || (live.kind_explicit && live.kind != initial.kind)
            || live.kind_explicit != initial.kind_explicit
            || live.resolution != initial.resolution
            || live.title_contains != initial.title_contains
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
        value => size_to_bytes(value).map(Some),
    }
}

pub fn is_min_seeders_text(value: &str) -> bool {
    parse_min_seeders_text(value).is_ok()
}

pub fn is_size_text(value: &str) -> bool {
    parse_size_text(value).is_ok()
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

    pub fn label(&self) -> String {
        if self.browse {
            return "browse".into();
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

#[derive(Clone)]
pub struct SearchOutcome {
    pub request: SearchRequest,
    pub releases: Arc<[Release]>,
    /// Parallel to `releases`.
    pub release_ids: Arc<[ReleaseId]>,
    pub matched_indexers: Option<Vec<IndexerRef>>,
    /// Indexers that failed while others answered; their rows are missing.
    pub failures: Vec<IndexerAnswer>,
    /// The TVmaze answer for this search's show: `None` until it lands, when
    /// no show matched, or when the query names none.
    pub schedule: Option<ShowSchedule>,
    pub airdates_failed: bool,
    pub skipped_indexers: usize,
    pub skipped_releases: usize,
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
        let release_ids = ReleaseId::fresh(releases.len()).collect();
        Self {
            request,
            releases: releases.into(),
            release_ids,
            matched_indexers,
            failures: Vec::new(),
            schedule: None,
            airdates_failed: false,
            skipped_indexers: 0,
            skipped_releases: 0,
            target_count: 0,
            other_episodes: 0,
        }
    }

    pub fn with_schedule(&self, schedule: Option<ShowSchedule>, failed: bool) -> Self {
        Self {
            schedule,
            airdates_failed: failed,
            ..self.clone()
        }
    }

    /// The same listings (same identities) under another request's outcome.
    pub(crate) fn same_listings(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.release_ids, &other.release_ids)
    }
}

impl fmt::Debug for SearchOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SearchOutcome")
            .field("request", &self.request)
            .field("releases", &self.releases.len())
            .field("failures", &self.failures.len())
            .field("schedule", &self.schedule.as_ref().map(ShowSchedule::name))
            .field("airdates_failed", &self.airdates_failed)
            .finish_non_exhaustive()
    }
}

/// A streaming search's answers, merged in target order.
///
/// Wraps the client's [`MergedSearch`] (whose answers keep only their error,
/// indexer and skip count here) and keeps the merged listings with stable
/// identities, rebuilt once per answer rather than once per paint.
#[derive(Clone)]
pub struct StreamedSearch {
    merged: MergedSearch,
    /// Listing count of each answer, parallel to `merged.answers`.
    lengths: Vec<usize>,
    releases: Arc<[Release]>,
    ids: Arc<[ReleaseId]>,
}

impl StreamedSearch {
    pub fn new(indexers: Vec<IndexerRef>) -> Self {
        Self {
            merged: MergedSearch::new(indexers),
            lengths: Vec::new(),
            releases: Arc::from(Vec::new()),
            ids: Arc::from(Vec::new()),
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
        !self.releases.is_empty()
    }

    pub fn releases(&self) -> &Arc<[Release]> {
        &self.releases
    }

    pub fn failures(&self) -> Vec<IndexerAnswer> {
        self.merged.failures().cloned().collect()
    }

    pub fn skipped_releases(&self) -> usize {
        self.merged.skipped_releases()
    }

    /// The search's error, only when every indexer failed.
    pub fn all_failed(&self) -> Option<String> {
        self.merged.all_failed()
    }

    /// Insert `answer` at its target-order position (as `MergedSearch::add`).
    pub fn add(&mut self, mut answer: IndexerAnswer) {
        let rank = |indexer: &IndexerRef| {
            self.merged
                .indexers
                .iter()
                .position(|target| target.indexer_id == indexer.indexer_id)
                .unwrap_or(usize::MAX)
        };
        let own = rank(&answer.indexer);
        let at = self
            .merged
            .answers
            .partition_point(|existing| rank(&existing.indexer) <= own);
        let before: usize = self.lengths[..at].iter().sum();
        let new = std::mem::take(&mut answer.releases);
        let mut releases = Vec::with_capacity(self.releases.len() + new.len());
        releases.extend_from_slice(&self.releases[..before]);
        let mut ids = Vec::with_capacity(releases.capacity());
        ids.extend_from_slice(&self.ids[..before]);
        ids.extend(ReleaseId::fresh(new.len()));
        self.lengths.insert(at, new.len());
        releases.extend(new);
        releases.extend_from_slice(&self.releases[before..]);
        ids.extend_from_slice(&self.ids[before..]);
        self.releases = releases.into();
        self.ids = ids.into();
        self.merged.answers.insert(at, answer);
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
    pub matched_indexers: Option<Vec<IndexerRef>>,
    pub schedule: Option<ShowSchedule>,
    pub airdates_failed: bool,
    pub skipped_indexers: usize,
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
            releases: merged.releases.clone(),
            release_ids: merged.ids.clone(),
            matched_indexers: self.matched_indexers.clone(),
            failures: merged.failures(),
            target_count: merged.indexers().len(),
            other_episodes: self.other_episodes,
            skipped_indexers: self.skipped_indexers,
            skipped_releases: merged.skipped_releases(),
            schedule: self.schedule.clone(),
            airdates_failed: self.airdates_failed,
        })
    }

    pub(crate) fn targets_known(&mut self, targets: ParsedRows<IndexerRef>, now: Instant) {
        if self.phase == SearchPhase::Resolving {
            self.phase_started = now;
        }
        self.phase = SearchPhase::Searching;
        if self.request.indexer.is_some() {
            self.matched_indexers = Some(targets.rows.clone());
        }
        self.skipped_indexers = targets.skipped;
        self.merged = Some(StreamedSearch::new(targets.rows));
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
    pub release: Release,
    pub id: ReleaseId,
    pub selected: bool,
    /// Why the release looks fake; only shown rows (`x`) can carry one.
    pub suspect: Option<Suspicion>,
    pub group: Option<EncodeIdentity>,
    pub group_size: usize,
    /// 0 for the head or a standalone row.
    pub alternate_number: usize,
    pub expanded: bool,
    /// Selected alternates hidden under this head.
    pub folded_picks: usize,
}

impl ResultRow {
    /// A standalone row with a fresh identity.
    pub fn new(position: usize, release: Release) -> Self {
        Self {
            position,
            release,
            id: ReleaseId::fresh(1).next().unwrap_or(ReleaseId(0)),
            selected: false,
            suspect: None,
            group: None,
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
            cycle_next(SortOrder::Title, &SORT_CYCLE),
            SortOrder::Quality
        );
        assert_eq!(
            cycle_next(SortOrder::Largest, &SORT_CYCLE),
            SortOrder::Quality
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
        modes.live_mut().kind = KindFilter::Packs; // automatic, not a preference
        modes.live_mut().sort_order = SortOrder::Newest;
        assert!(!modes.is_modified());
        modes.live_mut().min_seeders = 3u64.into();
        assert!(modes.is_modified());
        assert!(modes.switch(true));
        let live = modes.live_mut();
        live.sort_order = SortOrder::Title;
        live.sort_explicit = true;
        live.hide_suspect = false;
        live.season_only = false;
        assert!(modes.is_modified() && modes.reset());
        assert_eq!(modes.live(), &launch);
        assert!(!modes.is_modified() && !modes.reset());
        assert!(modes.switch(false));
        assert_eq!(modes.live().min_seeders, 3u64.into());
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
        modes.live_mut().title_contains = "search".into();
        assert!(modes.switch(true) && !modes.switch(true));
        assert!(!modes.live().season_only && modes.live().title_contains.is_empty());
        modes.live_mut().title_contains = "browse".into();
        assert!(modes.switch(false));
        assert_eq!(modes.live().title_contains, "search");
    }

    #[test]
    fn numeric_drafts_validate_like_the_launch_flags() {
        assert_eq!(parse_min_seeders_text("  "), Ok(0u64.into()));
        assert_eq!(parse_min_seeders_text(" 7 "), Ok(7u64.into()));
        assert!(!is_min_seeders_text("-1") && !is_min_seeders_text("x"));
        assert_eq!(parse_size_text(""), Ok(None));
        assert_eq!(parse_size_text(" 1 "), Ok(Some((1u64 << 30).into())));
        assert!(!is_size_text("1 parsec") && is_size_text("700MiB"));
    }

    #[test]
    fn request_label_names_browse_or_quotes_the_safe_query() {
        let browse = SearchRequest::new("", true, None, Some(vec![2000u64.into()]));
        assert_eq!(browse.label(), "browse");
        let search = SearchRequest::new("dune\x07 part", false, None, None);
        assert_eq!(search.label(), "“dune part”");
        let long = SearchRequest::new("x".repeat(80), false, None, None);
        assert_eq!(long.label(), format!("“{}…”", "x".repeat(59)));
    }

    #[test]
    fn streamed_answers_merge_in_target_order_and_keep_identities() {
        let indexers: Vec<IndexerRef> = (1..=3u64)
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
        let mut merged = StreamedSearch::new(indexers.clone());
        merged.add(answer(2, &["C1"]));
        let c1 = merged.ids[0];
        merged.add(answer(0, &["A1", "A2"]));
        merged.add(IndexerAnswer {
            indexer: indexers[1].clone(),
            releases: Vec::new(),
            error: Some("boom".into()),
            skipped: 0,
        });
        let titles: Vec<_> = merged.releases().iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["A1", "A2", "C1"]);
        assert_eq!(merged.ids[2], c1);
        assert_eq!(merged.answered(), 3);
        assert_eq!(merged.skipped_releases(), 2);
        assert_eq!(merged.failures().len(), 1);
        assert_eq!(merged.all_failed(), None);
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
