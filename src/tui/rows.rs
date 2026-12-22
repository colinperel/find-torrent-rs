//! The rows on screen: the cached response narrowed by the local filters,
//! plus the picks, encode groups, library matches and suspect flags.
//! No terminal, no network.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use time::Date;

use crate::airdates::{ShowSchedule, local_today};
use crate::formatting::grouped;
use crate::library::LibraryScan;
use crate::models::{ContentKey, Magnitude, Release};
use crate::results::{ExclusionReason, ListingFacts, Overlays, filter_with_facts, suspicion};
use crate::titles::{EncodeIdentity, Kind, KindFilter, SeasonKey, SeriesYears, casefold};
use crate::tui::state::{
    Listing, ListingKey, ReleaseId, ResultRow, SearchOutcome, TuiFilters, listing_key,
};

/// The most rows `+` can show.
pub const SHOW_CEILING: usize = 500;

/// Counts the summary reports for the derived rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreparedCounts {
    /// Every derived row, folded alternates included.
    pub displayed: usize,
    /// Listings received, counting those that named another episode.
    pub received_count: usize,
    pub filtered_count: usize,
    pub deduplicated_count: usize,
}

/// Where the cursor was, by listing identity, so it can follow the same
/// release across a re-rank, a re-filter or a streamed reply.
#[derive(Clone)]
pub struct CursorAnchor {
    id: ReleaseId,
    listing: Option<ListingKey>,
    group: Option<EncodeIdentity>,
    content: Option<ContentKey>,
    selected: bool,
    season: Option<SeasonKey>,
}

// Listing and content keys may carry tracker credentials.
impl std::fmt::Debug for CursorAnchor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CursorAnchor")
            .field("id", &self.id)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl CursorAnchor {
    pub fn of(row: &ResultRow) -> Self {
        Self {
            id: row.id,
            listing: listing_key(&row.release),
            group: row.analysis.facts.identity.clone(),
            content: row.release.content_key(),
            selected: row.selected,
            season: row.season.clone(),
        }
    }
}

/// For rows arriving from a search: a cursor still on the first row stays on
/// the first row (the best so far) instead of following that release down the
/// list, unless picked or anchored to a Season candidate. A pack on row
/// one may become a hidden alternate when a better listing arrives.
pub fn keep_top(anchor: Option<CursorAnchor>, cursor_row: usize) -> Option<CursorAnchor> {
    anchor.filter(|anchor| cursor_row != 0 || anchor.selected || anchor.season.is_some())
}

struct MatchCache {
    library: Option<Arc<LibraryScan>>,
    schedule: Option<ShowSchedule>,
    today: Date,
    matches: HashMap<String, Option<String>>,
}

impl MatchCache {
    fn same_context(
        &self,
        library: &Arc<LibraryScan>,
        schedule: Option<&ShowSchedule>,
        today: Date,
    ) -> bool {
        self.library
            .as_ref()
            .is_some_and(|cached| Arc::ptr_eq(cached, library))
            && match (&self.schedule, schedule) {
                (None, None) => true,
                (Some(cached), Some(schedule)) => cached.same_snapshot(schedule),
                _ => false,
            }
            && self.today == today
    }
}

/// One filter/rank pass. Keep the groups and their accounting together,
/// including the empty projection used between searches.
#[derive(Default)]
struct DerivedRows {
    years: SeriesYears,
    groups: Vec<Vec<ResultRow>>,
    prepared: Option<PreparedCounts>,
    has_packs_and_episodes: bool,
    hidden: std::collections::BTreeMap<ExclusionReason, usize>,
    hidden_reasons: Vec<String>,
    library_hidden_title: Option<String>,
    suspect_total: usize,
    foreign_total: usize,
    kept_count: usize,
    unhidden: usize,
}

pub struct RowModel {
    pub library: Option<Arc<LibraryScan>>,
    pub library_warnings: Vec<String>,
    pub show_limit: usize,
    /// The first `+`/`-` (or `--show`) fixes the row count for the session.
    pub show_manual: bool,
    pub has_packs_and_episodes: bool,
    pub hidden_reasons: Vec<String>,
    hidden: std::collections::BTreeMap<ExclusionReason, usize>,
    /// Suspects among the rows that reached the suspect filter, and how many
    /// of them it hid (0 while `x` shows them).
    pub suspect_total: usize,
    pub suspect_hidden: usize,
    pub foreign_total: usize,
    pub foreign_hidden: usize,
    pub library_hidden: usize,
    /// Matched library label when hidden-in-library rows share a dominant title.
    pub library_hidden_title: Option<String>,
    pub kind_hidden: usize,
    pub resolution_hidden: usize,
    pub season_hidden: usize,
    outcome: Option<SearchOutcome>,
    prepared: Option<PreparedCounts>,
    /// Kept rows before the row cap (used to check whether library_hidden dominates).
    kept_count: usize,
    /// Kept rows with the library hide undone, capped like the rows.
    unhidden: usize,
    /// Picks and explicit fold choices survive local filtering.
    view: ViewState,
    /// Every derived row, by encode group; the head first.
    groups: Vec<Vec<ResultRow>>,
    /// `(group, member)` of each row on screen, in table order.
    visible: Vec<(usize, usize)>,
    clock: Box<dyn Fn() -> Date + Send>,
    today: Date,
    matches: RefCell<Option<MatchCache>>,
    status: RefCell<crate::formatting::StatusCache>,
}

impl RowModel {
    pub fn new(show_limit: usize, show_explicit: bool) -> Self {
        Self {
            library: None,
            library_warnings: Vec::new(),
            show_limit,
            show_manual: show_explicit,
            has_packs_and_episodes: false,
            hidden_reasons: Vec::new(),
            hidden: Default::default(),
            suspect_total: 0,
            suspect_hidden: 0,
            foreign_total: 0,
            foreign_hidden: 0,
            library_hidden: 0,
            library_hidden_title: None,
            kind_hidden: 0,
            resolution_hidden: 0,
            season_hidden: 0,
            outcome: None,
            prepared: None,
            kept_count: 0,
            unhidden: 0,
            view: ViewState::default(),
            groups: Vec::new(),
            visible: Vec::new(),
            clock: Box::new(local_today),
            today: local_today(),
            matches: RefCell::new(None),
            status: RefCell::default(),
        }
    }

    /// Today, for the unaired check; replaceable so tests pin the date.
    #[cfg(test)]
    pub fn set_clock(&mut self, clock: Box<dyn Fn() -> Date + Send>) {
        self.today = clock();
        self.clock = clock;
    }

    /// The date the current rows were derived against.
    pub fn today(&self) -> Date {
        self.today
    }

    /// The clock's date now (Up Next compares it to its cache).
    pub fn clock_today(&self) -> Date {
        (self.clock)()
    }

    pub fn outcome(&self) -> Option<&SearchOutcome> {
        self.outcome.as_ref()
    }

    pub fn prepared(&self) -> Option<&PreparedCounts> {
        self.prepared.as_ref()
    }

    /// Count from the same filter pass as the summary, before formatting.
    pub(super) fn excluded_by(&self, reason: ExclusionReason) -> usize {
        self.hidden.get(&reason).copied().unwrap_or(0)
    }

    /// How many rows would show with the library hide undone.
    pub fn unhidden_count(&self) -> usize {
        self.unhidden
    }

    // ── rows on screen ───────────────────────────────────────────────

    pub fn rows(&self) -> impl ExactSizeIterator<Item = &ResultRow> + '_ {
        self.visible.iter().map(|&(g, m)| &self.groups[g][m])
    }

    pub fn row(&self, index: usize) -> Option<&ResultRow> {
        let &(g, m) = self.visible.get(index)?;
        Some(&self.groups[g][m])
    }

    pub fn len(&self) -> usize {
        self.visible.len()
    }

    pub fn is_empty(&self) -> bool {
        self.visible.is_empty()
    }

    /// Alternates hidden in collapsed groups.
    pub fn folded_count(&self) -> usize {
        self.groups.iter().map(Vec::len).sum::<usize>() - self.visible.len()
    }

    pub fn folded_packs(&self) -> usize {
        self.rows()
            .filter(|row| row.season.is_some() && !row.expanded)
            .map(|row| row.group_size - 1)
            .sum()
    }

    // ── suspects ─────────────────────────────────────────────────────

    /// Visible rows flagged as suspect.
    pub fn suspect_shown_count(&self) -> usize {
        self.rows().filter(|row| row.suspect.is_some()).count()
    }

    // ── library ──────────────────────────────────────────────────────

    /// The TVmaze progress line for the outcome's show, if any.
    pub fn show_status(&self, width: usize) -> Option<Arc<str>> {
        let library = self.library.as_ref()?;
        let outcome = self.outcome.as_ref()?;
        self.status
            .borrow_mut()
            .render(library, outcome.schedule(), self.today, width)
    }

    /// True once a scan has run and at least one root was readable.
    pub fn library_check_active(&self) -> bool {
        self.library
            .as_ref()
            .is_some_and(|library| library.is_active())
    }

    pub fn library_match(&self, release: &Release) -> Option<String> {
        if !self.library_check_active() {
            return None;
        }
        let library = self.library.as_ref()?;
        let schedule = self.outcome.as_ref().and_then(SearchOutcome::schedule);
        let mut cache = self.matches.borrow_mut();
        if !cache
            .as_ref()
            .is_some_and(|cache| cache.same_context(library, schedule, self.today))
        {
            *cache = Some(MatchCache {
                library: Some(library.clone()),
                schedule: schedule.cloned(),
                today: self.today,
                matches: HashMap::new(),
            });
        }
        let cache = cache.as_mut()?;
        cache
            .matches
            .entry(release.title.clone())
            .or_insert_with(|| library.match_title(&release.title, schedule, Some(self.today)))
            .clone()
    }

    /// Library matches among the rows on screen: the rows that carry ◆.
    /// Hidden matches are "N hidden in library" instead.
    pub fn in_library_count(&self) -> usize {
        if !self.library_check_active() {
            return 0;
        }
        self.rows()
            .filter(|row| self.library_match(&row.release).is_some())
            .count()
    }

    /// True when library hiding removed strictly more than half of post-filter matches.
    pub fn library_hidden_dominant(&self) -> bool {
        self.library_hidden > 0 && self.library_hidden > self.kept_count
    }

    // ── deriving ─────────────────────────────────────────────────────

    /// Re-rank and re-narrow `outcome`: local, never a request.
    /// Resolve the request's defaults with [`TuiFilters::derive_automatic`]
    /// when entering or restoring a search, before deriving its rows.
    ///
    /// Without an explicit `--show` or `+`/`-` cap (`show_manual`), every
    /// filtered encode group up to `SHOW_CEILING` is kept and scrolled.
    pub fn derive(&mut self, outcome: Option<SearchOutcome>, filters: &TuiFilters) {
        let same = match (&self.outcome, &outcome) {
            (Some(old), Some(new)) => old.same_listings(new),
            _ => false,
        };
        if !same {
            *self.matches.get_mut() = None;
        }
        self.outcome = outcome;
        self.today = (self.clock)();
        if let Some(outcome) = &self.outcome
            && !self.show_manual
        {
            self.show_limit = SHOW_CEILING.min(outcome.len());
        }
        let rows = self
            .outcome
            .as_ref()
            .map(|outcome| self.derive_rows(outcome, filters))
            .unwrap_or_default();
        // Keep the existing public counters, all from this same pass.
        use ExclusionReason as Reason;
        self.hidden = rows.hidden;
        self.suspect_hidden = self.excluded_by(Reason::Suspect);
        self.foreign_hidden = self.excluded_by(Reason::English);
        self.season_hidden = self.excluded_by(Reason::Season);
        self.kind_hidden = self.excluded_by(Reason::Kind);
        self.resolution_hidden = self.excluded_by(Reason::Resolution);
        self.library_hidden = self.excluded_by(Reason::Library);
        self.suspect_total = rows.suspect_total;
        self.foreign_total = rows.foreign_total;
        self.kept_count = rows.kept_count;
        self.unhidden = rows.unhidden;
        self.hidden_reasons = rows.hidden_reasons;
        self.library_hidden_title = rows.library_hidden_title;
        self.has_packs_and_episodes = rows.has_packs_and_episodes;
        self.prepared = rows.prepared;
        self.view.update_years(rows.years);
        self.groups = rows.groups;
        self.project_rows();
    }

    fn derive_rows(&self, outcome: &SearchOutcome, filters: &TuiFilters) -> DerivedRows {
        let (mut packs, mut episodes) = (false, false);
        for listing in outcome.listings() {
            match listing.analysis.facts.kind {
                Kind::Pack => packs = true,
                Kind::Episode => episodes = true,
                _ => {}
            }
            if packs && episodes {
                break;
            }
        }
        let listings: Vec<&Listing> = outcome.listings().collect();
        let releases: Vec<&Release> = listings.iter().map(|l| &*l.release).collect();
        let facts: Vec<_> = listings.iter().map(|l| &l.analysis.facts).collect();
        let releases = &releases[..];
        let hide = filters.hide_in_library && self.library_check_active();
        let filtered = {
            let schedule = outcome.schedule();
            let today = self.today;
            let suspect = move |release: &Release| suspicion(release, schedule, today);
            let in_library = |release: &Release| self.library_match(release).is_some();
            let marked = |release: &Release| self.is_marked(release);
            filter_with_facts(
                releases,
                &filters.effective,
                Overlays {
                    suspect: Some(&suspect),
                    in_library: hide.then_some(&in_library as &dyn Fn(&Release) -> bool),
                    prefer_listing: (!self.view.selected_keys.is_empty())
                        .then_some(&marked as &dyn Fn(&Release) -> bool),
                },
                Some(&facts),
                filters.preferred_title(&outcome.request).as_ref(),
            )
        };
        use ExclusionReason as Reason;
        let mut library_hidden_title = None;
        if !filtered.library_hidden_rows.is_empty() {
            let mut label_counts: HashMap<String, usize> = HashMap::new();
            let mut first_order: Vec<String> = Vec::new();
            for &i in &filtered.library_hidden_rows {
                if let Some(matched) = self.library_match(releases[i]) {
                    let count = label_counts.entry(matched.clone()).or_insert(0);
                    if *count == 0 {
                        first_order.push(matched);
                    }
                    *count += 1;
                }
            }
            if let Some(top) = first_order
                .into_iter()
                .max_by_key(|label| label_counts[label])
                .filter(|label| label_counts[label] * 2 > filtered.count(Reason::Library))
            {
                library_hidden_title = Some(top);
            }
        }
        let kind_label = if filters.effective.kind == KindFilter::Packs {
            "episode"
        } else {
            "pack"
        };
        let suffix = if filtered.count(Reason::Kind) != 1 {
            "s"
        } else {
            ""
        };
        let label = |reason: Reason, count: usize| match reason {
            Reason::Protocol => format!("non-{}", filters.effective.protocol_filter.as_str()),
            Reason::Seeders => {
                let unit = if filters.effective.min_seeders == Magnitude::from(1) {
                    "seeder"
                } else {
                    "seeders"
                };
                format!("under {} {unit}", grouped(&filters.effective.min_seeders))
            }
            Reason::Size => "over size / unknown".into(),
            Reason::Duplicate => if count == 1 {
                "duplicate"
            } else {
                "duplicates"
            }
            .into(),
            Reason::Title => "not title match".into(),
            Reason::Season => if count == 1 {
                "other season"
            } else {
                "other seasons"
            }
            .into(),
            Reason::Suspect => "suspect".into(),
            Reason::English => "foreign".into(),
            Reason::Kind => format!("{kind_label}{suffix}"),
            Reason::Resolution => if count == 1 {
                "other resolution"
            } else {
                "other resolutions"
            }
            .into(),
            Reason::Library => "owned".into(),
        };
        let mut reasons: Vec<_> = filtered
            .hidden
            .iter()
            .filter(|&(_, &count)| count > 0)
            .map(|(&reason, &count)| (count, label(reason, count)))
            .collect();
        if outcome.other_episodes > 0 {
            reasons.insert(0, (outcome.other_episodes, "not exact episode".into()));
        }
        let years = if filters.season_sort || !self.view.open_seasons.is_empty() {
            SeriesYears::collect(facts.iter().filter_map(|f| f.pack.as_ref()))
        } else {
            SeriesYears::default()
        };
        let mut groups = encode_groups(releases, &filtered.kept, &facts);
        let mut keys = Vec::new();
        if filters.season_sort {
            keys.resize(facts.len(), None);
            for (_, members) in &groups {
                if let [i] = members.as_slice()
                    && let Some(key) = facts[*i].pack.as_ref().and_then(|p| years.resolve(p))
                {
                    keys[*i] = Some(key);
                }
            }
            groups.sort_by(|a, b| {
                let ka = &keys[a.1[0]];
                let kb = &keys[b.1[0]];
                (ka.is_none(), ka).cmp(&(kb.is_none(), kb))
            });
        }
        let show = self.show_limit;
        // The cap applies to groups, but every other exclusion (and the
        // received total) counts releases, including alternate encodes.
        let over = groups
            .iter()
            .skip(show)
            .map(|(_, members)| members.len())
            .sum::<usize>();
        if over > 0 {
            reasons.push((over, "over row cap (+)".into()));
        }
        reasons.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
        let hidden_reasons = reasons
            .into_iter()
            .map(|(count, reason)| format!("{} {reason}", grouped(count)))
            .collect();
        let groups: Vec<Vec<ResultRow>> = groups
            .iter()
            .take(show)
            .map(|(key, members)| {
                members
                    .iter()
                    .enumerate()
                    .map(|(member, &i)| ResultRow {
                        position: 0,
                        release: listings[i].release.clone(),
                        analysis: listings[i].analysis.clone(),
                        id: listings[i].id,
                        selected: self.is_marked(releases[i]),
                        suspect: filtered.flags[i].clone(),
                        group: key.clone(),
                        season: keys.get_mut(i).and_then(Option::take),
                        group_extras: false,
                        group_size: members.len(),
                        alternate_number: member,
                        expanded: false,
                        folded_picks: 0,
                    })
                    .collect()
            })
            .collect();
        let prepared = Some(PreparedCounts {
            displayed: groups.iter().map(Vec::len).sum(),
            received_count: releases.len() + outcome.other_episodes,
            filtered_count: filtered.filtered_count,
            deduplicated_count: filtered.deduplicated_count,
        });
        DerivedRows {
            years,
            groups,
            prepared,
            has_packs_and_episodes: packs && episodes,
            hidden: filtered.hidden,
            hidden_reasons,
            library_hidden_title,
            suspect_total: filtered.suspect_total,
            foreign_total: filtered.foreign_total,
            kept_count: filtered.kept.len(),
            unhidden: filtered.unhidden.len().min(show),
        }
    }

    fn project_rows(&mut self) {
        self.visible.clear();
        let is_browse = self.outcome.as_ref().is_some_and(|o| o.request.browse);
        let total: usize = self.groups.iter().map(Vec::len).sum();
        let mut g = 0;
        while g < self.groups.len() {
            // Season units are adjacent after ordering. Leave the capped
            // groups intact for selection and submission.
            if let Some(key) = self.groups[g][0].season.as_ref() {
                let end = g + self.groups[g..]
                    .iter()
                    .take_while(|group| group[0].season.as_ref() == Some(key))
                    .count();
                let size = end - g;
                let expanded = size > 1 && self.view.open_seasons.contains(key);
                let extras = self.groups[g..end].iter().any(|unit| {
                    unit[0]
                        .analysis
                        .facts
                        .pack
                        .as_ref()
                        .is_some_and(|p| p.extras)
                });
                let picks = if expanded {
                    0
                } else {
                    self.groups[g + 1..end]
                        .iter()
                        .filter(|unit| unit[0].selected)
                        .count()
                };
                let head = self.visible.len() + 1;
                for (i, unit) in self.groups[g..end].iter_mut().enumerate() {
                    let row = &mut unit[0];
                    row.group_size = size;
                    row.alternate_number = i;
                    row.group_extras = extras;
                    row.expanded = expanded;
                    row.folded_picks = if i == 0 { picks } else { 0 };
                    row.position = head + if expanded { i } else { 0 };
                    if expanded || i == 0 {
                        self.visible.push((g + i, 0));
                    }
                }
                g = end;
                continue;
            }
            let group = &mut self.groups[g];
            let group_len = group.len();
            let default_expanded = !is_browse && group_len > 1 && group_len * 2 > total;
            let (head, alternates) = group.split_first_mut().expect("nonempty encode group");
            head.expanded = head.group.as_ref().is_some_and(|key| {
                self.view
                    .group_overrides
                    .get(key)
                    .copied()
                    .unwrap_or(default_expanded)
            });
            head.folded_picks = if head.expanded {
                0
            } else {
                alternates.iter().filter(|row| row.selected).count()
            };
            head.position = self.visible.len() + 1;
            self.visible.push((g, 0));
            for (m, row) in alternates.iter_mut().enumerate() {
                row.expanded = head.expanded;
                if row.expanded {
                    row.position = self.visible.len() + 1;
                    self.visible.push((g, m + 1));
                } else {
                    row.position = head.position;
                }
            }
            g += 1;
        }
    }

    /// `z` on a grouped row: expand or fold versions or packs. False when the row
    /// is not in a group.
    pub fn toggle_group(&mut self, index: usize) -> bool {
        if let Some(row) = self.row(index)
            && let Some(key) = row.season.clone()
        {
            if row.group_size < 2 {
                return false;
            }
            if row.expanded {
                self.view.open_seasons.remove(&key);
            } else {
                self.view.open_seasons.insert(key);
            }
            self.project_rows();
            return true;
        }
        let Some((key, expanded)) = self
            .row(index)
            .and_then(|row| row.group.clone().map(|key| (key, row.expanded)))
        else {
            return false;
        };
        self.view.group_overrides.insert(key, !expanded);
        self.project_rows();
        true
    }

    // ── picks ────────────────────────────────────────────────────────

    /// Every picked row, folded alternates included. Collapsing a group is
    /// display only; filters and the cap can make a pick unavailable, never
    /// reassign it.
    pub fn picked(&self) -> Vec<&ResultRow> {
        self.groups
            .iter()
            .flatten()
            .filter(|row| row.selected)
            .collect()
    }

    /// Whether any listing is marked, shown or not.
    pub fn has_marks(&self) -> bool {
        !self.view.selected_keys.is_empty()
    }

    fn is_marked(&self, release: &Release) -> bool {
        !self.view.selected_keys.is_empty()
            && listing_key(release).is_some_and(|key| self.view.selected_keys.contains(&key))
    }

    /// Mark or unmark the row on screen at `index`. False (and unchanged)
    /// when it cannot be grabbed.
    pub fn set_selected(&mut self, index: usize, selected: bool) -> bool {
        let Some(&(g, m)) = self.visible.get(index) else {
            return false;
        };
        let row = &mut self.groups[g][m];
        let Some(key) = listing_key(&row.release) else {
            return false;
        };
        row.selected = selected;
        if selected {
            self.view.selected_keys.insert(key);
        } else {
            self.view.selected_keys.remove(&key);
        }
        true
    }

    /// `a`: mark every grabbable row on screen. Returns how many were not
    /// grabbable and so skipped.
    pub fn select_all(&mut self) -> usize {
        let mut skipped = 0;
        for index in 0..self.visible.len() {
            if !self.set_selected(index, true) {
                skipped += 1;
            }
        }
        skipped
    }

    /// Unmark a finished batch's picks. Returns the rows on screen whose
    /// mark or badge changed.
    pub fn finish_picks<'a>(
        &mut self,
        picks: impl IntoIterator<Item = &'a ResultRow>,
    ) -> Vec<usize> {
        let keys: HashSet<ListingKey> = picks
            .into_iter()
            .filter_map(ResultRow::listing_key)
            .collect();
        for key in &keys {
            self.view.selected_keys.remove(key);
        }
        let mut refresh = Vec::new();
        for row in self.groups.iter_mut().flatten() {
            if row.listing_key().is_some_and(|key| keys.contains(&key)) {
                row.selected = false;
                // Hidden rows share their visible head's position.
                refresh.push(row.position - 1);
            }
        }
        refresh.dedup();
        self.project_rows();
        refresh
    }

    /// A new search: picks and expansion belonged to the old results.
    pub fn reset_view(&mut self) {
        self.clear_marks();
        self.view = ViewState::default();
    }

    /// Hand the current choices to a replacement's rollback point.
    pub(super) fn take_view(&mut self) -> ViewState {
        std::mem::take(&mut self.view)
    }

    /// Replace picks and group toggles with `view`'s; the caller re-derives.
    pub fn restore_view(&mut self, view: ViewState) {
        self.view = view;
    }

    pub fn clear_marks(&mut self) {
        self.view.selected_keys.clear();
        for row in self.groups.iter_mut().flatten() {
            row.selected = false;
            row.folded_picks = 0;
        }
    }

    // ── the row cap ──────────────────────────────────────────────────

    /// `+`/`-`: change the row cap within the cached response. Returns the
    /// ceiling when the cap changed (and is now fixed for the session); the
    /// caller re-derives.
    pub fn bump_show(&mut self, delta: isize) -> Option<usize> {
        let outcome = self.outcome.as_ref()?;
        let ceiling = SHOW_CEILING.min(outcome.len());
        let new_limit = if delta > 0 {
            if self.show_limit >= ceiling {
                return None;
            }
            self.show_limit
                .saturating_add(delta.unsigned_abs())
                .min(ceiling)
        } else {
            let base = if self.show_manual {
                self.show_limit.min(ceiling)
            } else {
                self.groups.len().min(ceiling)
            };
            if base <= 1 {
                return None;
            }
            base.saturating_sub(delta.unsigned_abs()).max(1)
        };
        if self.show_manual && new_limit == self.show_limit {
            return None;
        }
        self.show_limit = new_limit;
        self.show_manual = true;
        Some(ceiling)
    }

    // ── cursor identity ──────────────────────────────────────────────

    pub fn anchor(&self, index: usize) -> Option<CursorAnchor> {
        self.row(index).map(CursorAnchor::of)
    }

    /// Prefer the exact object, then an equivalent listing on a rebuilt snapshot.
    fn anchored_listing(&self, anchor: &CursorAnchor) -> Option<&ResultRow> {
        let mut rows = self.groups.iter().flatten();
        rows.clone().find(|row| row.id == anchor.id).or_else(|| {
            let key = anchor.listing.as_ref()?;
            rows.find(|row| row.listing_key().as_ref() == Some(key))
        })
    }

    /// A passive refresh must not substitute a new head for the cursor release.
    pub fn reveal_anchor(&mut self, anchor: Option<&CursorAnchor>) {
        if let Some(key) = anchor
            .and_then(|a| self.anchored_listing(a))
            .filter(|r| r.alternate_number > 0 && !r.expanded)
            .and_then(|r| r.season.clone())
        {
            self.view.open_seasons.insert(key);
            self.project_rows();
        }
    }

    /// Folded listings share their head's position. When a listing is gone
    /// only strict encode or content evidence can provide a fallback.
    pub fn anchor_index(&self, anchor: Option<&CursorAnchor>) -> usize {
        let Some(anchor) = anchor else { return 0 };
        if let Some(row) = self.anchored_listing(anchor) {
            return row.position - 1;
        }
        let rows: Vec<&ResultRow> = self.rows().collect();
        if let Some(group) = &anchor.group
            && let Some(index) = rows
                .iter()
                .position(|row| row.group.as_ref() == Some(group))
        {
            return index;
        }
        // A duplicate may replace the row in the results, but never its pick.
        if let Some(content) = &anchor.content
            && let Some(index) = rows
                .iter()
                .position(|row| row.release.content_key().as_ref() == Some(content))
        {
            return index;
        }
        0
    }
}

/// Picks and group toggles saved by [`RowModel::take_view`].
#[derive(Clone, Default)]
pub struct ViewState {
    selected_keys: HashSet<ListingKey>,
    open_seasons: HashSet<SeasonKey>,
    years: SeriesYears,
    group_overrides: HashMap<EncodeIdentity, bool>,
}

impl ViewState {
    /// A first date refines the existing key; a remake splits it and
    /// invalidates earlier choices. This also covers locally hidden groups.
    fn update_years(&mut self, years: SeriesYears) {
        if years == self.years {
            return;
        }
        self.open_seasons = self
            .open_seasons
            .drain()
            .filter_map(|mut key| {
                if years.ambiguous(&key.name) && !self.years.ambiguous(&key.name) {
                    return None;
                }
                if key.year.is_none() {
                    key.year = years.unique_year(&key.name);
                }
                Some(key)
            })
            .collect();
        self.years = years;
    }

    /// Drop the picks a finished grab sent.
    pub fn finish_picks<'a>(&mut self, picks: impl IntoIterator<Item = &'a ResultRow>) {
        for key in picks.into_iter().filter_map(ResultRow::listing_key) {
            self.selected_keys.remove(&key);
        }
    }
}

type Group = (Option<EncodeIdentity>, Vec<usize>);

/// Group ranked releases (indices into `releases`, in rank order) without
/// treating ambiguous listings as encodes.
fn encode_groups(releases: &[&Release], ranked: &[usize], facts: &[&ListingFacts]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut by_media: HashMap<EncodeIdentity, usize> = HashMap::new();
    for &i in ranked {
        match facts[i].identity.clone() {
            None => groups.push((None, vec![i])),
            Some(media) => match by_media.get(&media) {
                Some(&at) => groups[at].1.push(i),
                None => {
                    by_media.insert(media.clone(), groups.len());
                    groups.push((Some(media), vec![i]));
                }
            },
        }
    }
    let mut distinct: Vec<Group> = Vec::new();
    for (media, mut members) in groups {
        if members.len() == 1 {
            distinct.push((None, members));
            continue;
        }
        // Repeated encode names or download targets aren't evidence of a
        // new encode. Leave those listings separately accessible.
        members.sort_by_key(|&i| !releases[i].can_grab());
        let mut names: HashSet<String> = HashSet::new();
        let mut targets: HashSet<(&Magnitude, &str)> = HashSet::new();
        let mut encodes = Vec::new();
        for i in members {
            let release = releases[i];
            let name = casefold(&release.title);
            let target = release.grab_target();
            if names.contains(&name) || target.is_some_and(|t| targets.contains(&t)) {
                distinct.push((None, vec![i]));
                continue;
            }
            encodes.push(i);
            names.insert(name);
            targets.extend(target);
        }
        distinct.push((media.filter(|_| encodes.len() > 1), encodes));
    }
    let rank: HashMap<usize, usize> = ranked
        .iter()
        .enumerate()
        .map(|(position, &i)| (i, position))
        .collect();
    distinct.sort_by_key(|(_, members)| rank[&members[0]]);
    distinct
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    use crate::client::IndexerAnswer;
    use crate::models::{IndexerRef, ProtocolFilter, ReleaseProtocol, SortOrder};
    use crate::tui::state::{
        AnalyzedAnswer, SearchPhase, SearchRequest, Searching, StreamedSearch,
    };

    fn release(title: &str, guid: &str, seeders: u64, hash: Option<String>) -> Release {
        let mut payload = serde_json::json!({
            "title": title, "indexer": "Fixture", "protocol": "torrent",
            "guid": guid, "indexerId": 1, "seeders": seeders, "size": 1_000_000_000u64,
        });
        if let Some(hash) = hash {
            payload["infoHash"] = hash.into();
        }
        Release::from_payload(&payload).expect("valid fixture")
    }

    #[test]
    fn season_projection_caps_before_folding_and_keeps_exact_picks() {
        let names = [
            "Harbor Lights S03 2160p WEB-DL-A",
            "Harbor Lights S07 2160p WEB-DL-B",
            "Harbor.Lights.(1997).Season.3.S03.1080p.BluRay-C",
            "Harbor Lights S03 Part 1 1080p",
            "Harbor Lights S03E01 1080p HDTV-E",
            "Harbor Lights S07 1080p BluRay-F",
            "Harbor Lights S03 720p WEB-DL-G",
            "Harbor Lights S01-S03 720p",
        ];
        let snap = outcome(
            names
                .iter()
                .enumerate()
                .map(|(i, t)| release(t, t, 100 - i as u64, None))
                .collect(),
            false,
        );
        let mut f = filters();
        let mut m = model();
        m.derive(Some(snap.clone()), &f);
        assert_eq!(titles(&m), names);
        // Fixed A-H rank isolates projection from quality weights.
        f.season_sort = true;
        m.derive(Some(snap.clone()), &f);
        let check = |m: &RowModel, expected: &[usize], excluded: usize| {
            assert_eq!(
                titles(m),
                expected.iter().map(|&i| names[i]).collect::<Vec<_>>()
            );
            assert_eq!(m.len() + m.folded_count() + excluded, 8);
        };
        check(&m, &[0, 1, 3, 4, 7], 0);
        assert!(m.toggle_group(0));
        check(&m, &[0, 2, 6, 1, 3, 4, 7], 0);
        assert!(m.toggle_group(3));
        check(&m, &[0, 2, 6, 1, 5, 3, 4, 7], 0);
        m.set_selected(1, true);
        assert!(m.toggle_group(1));
        assert_eq!(m.row(0).unwrap().folded_picks, 1);
        m.select_all();
        assert_eq!(m.picked().len(), 7);
        assert!(m.picked().iter().all(|r| r.release.title != names[6]));
        f.effective.title_contains = "1997".into();
        m.derive(Some(snap.clone()), &f);
        check(&m, &[2], 7);
        assert_eq!(m.row(0).unwrap().group_size, 1);
        f.effective.title_contains.clear();
        m.bump_show(-6);
        m.derive(Some(snap.clone()), &f);
        check(&m, &[0], 6);
        assert_eq!(m.hidden_reasons, ["6 over row cap (+)"]);
        m.bump_show(6);
        m.derive(Some(snap), &f);
        check(&m, &[0, 1, 5, 3, 4, 7], 0);
    }

    #[test]
    fn season_order_is_numeric_and_hidden_remakes_split_undated_rows() {
        use crate::tui::state::TableSort;
        let mut f = filters();
        f.choose_sort(TableSort::Season, false);
        let mut m = model();
        let names = [
            "Harbor S10",
            "Harbor S02",
            "Harbor (1997) S01 1080p",
            "Harbor S01 720p",
            "Harbor (2020) S01",
        ];
        let snapshot = |n| {
            outcome(
                names[..n]
                    .iter()
                    .enumerate()
                    .map(|(i, t)| release(t, t, 50 - i as u64, None))
                    .collect(),
                false,
            )
        };
        m.derive(Some(snapshot(4)), &f);
        assert_eq!(titles(&m), [names[2], names[1], names[0]]);
        assert!(m.toggle_group(0));
        f.set_sort(Some(SortOrder::Quality), false);
        m.derive(Some(snapshot(4)), &f);
        assert_eq!(m.len(), 4);
        f.choose_sort(TableSort::Season, false);
        m.derive(Some(snapshot(4)), &f);
        assert!(m.row(0).unwrap().expanded);
        f.effective.min_seeders = 47.into();
        m.derive(Some(snapshot(5)), &f);
        assert_eq!(m.len(), 4);
        assert!(m.view.open_seasons.is_empty());
        assert!(m.rows().all(|r| r.group_size == 1));
    }

    #[test]
    fn folding_cannot_change_a_shared_targets_representative() {
        let mut f = filters();
        f.choose_sort(crate::tui::state::TableSort::Season, false);
        let mut m = model();
        let mut unavailable = release("Coast S01 2160p", "head", 100, None);
        unavailable.guid = None;
        let mut a = release("Coast S01 1080p", "shared", 80, Some("a".repeat(40)));
        a.magnet_url = Some(format!("magnet:?xt=urn:btih:{}", "c".repeat(40)));
        let mut b = a.clone();
        b.info_hash = Some("b".repeat(40));
        b.seeders = Some(20.into());
        let snap = outcome(
            vec![
                unavailable,
                a.clone(),
                b.clone(),
                release("Coast S02", "other", 10, None),
            ],
            false,
        );
        m.derive(Some(snap.clone()), &f);
        assert!(!m.row(0).unwrap().release.can_grab());
        assert_eq!(m.select_all(), 1);
        assert_eq!(m.picked().len(), 1);
        m.toggle_group(0);
        m.set_selected(2, true);
        m.derive(Some(snap), &f);
        assert_eq!(*m.picked()[0].release, b);
        assert!(!m.row(1).unwrap().selected);
        m.set_selected(1, true);
        for _ in 0..2 {
            m.toggle_group(0);
            let picks = m.picked();
            assert_eq!(picks.len(), 3);
            assert_eq!(*picks[0].release, a);
            let plan =
                crate::models::plan_grabs(picks.iter().enumerate().map(|(i, r)| (i, &*r.release)));
            assert_eq!(plan.send, [0, 2]);
            assert_eq!(plan.shared, [(1, 0)]);
        }
    }

    #[test]
    fn first_dated_pack_preserves_manual_expansion_until_a_remake_arrives() {
        let mut f = filters();
        f.choose_sort(crate::tui::state::TableSort::Season, true);
        let mut m = model();
        let [early, dated, split] = streamed([
            vec![
                release("Coast S03 720p", "a", 20, None),
                release("Coast S03 1080p", "b", 30, None),
            ],
            vec![release("Coast (1997) S07", "c", 40, None)],
            vec![release("Coast (2020) S07", "d", 50, None)],
        ]);
        m.derive(Some(early), &f);
        assert!(m.toggle_group(0));
        m.derive(Some(dated), &f);
        assert!(m.row(0).unwrap().expanded);
        assert_eq!(m.len(), 3);
        m.derive(Some(split), &f);
        assert!(m.view.open_seasons.is_empty());
        assert_eq!(m.len(), 4);
    }

    fn filters() -> TuiFilters {
        let mut filters =
            TuiFilters::new(ProtocolFilter::Any, SortOrder::Seeders, 0u64.into(), None);
        filters.effective.english_only = false;
        filters
    }

    fn browse_filters() -> TuiFilters {
        let mut f = filters();
        f.derive_automatic(&SearchRequest::new("", true, None, None));
        f
    }

    fn outcome(releases: Vec<Release>, browse: bool) -> SearchOutcome {
        SearchOutcome::new(SearchRequest::new("", browse, None, None), releases, None)
    }

    /// The snapshot after each reply of a streaming search, one per indexer.
    fn streamed<const N: usize>(replies: [Vec<Release>; N]) -> [SearchOutcome; N] {
        let indexers: Vec<_> = (1..=N as u64)
            .map(|id| IndexerRef {
                indexer_id: id.into(),
                name: format!("Fixture {id}"),
                enabled: true,
            })
            .collect();
        let now = Instant::now();
        let mut searching = Searching {
            request: SearchRequest::new("", true, None, None),
            generation: 1,
            phase: SearchPhase::Searching,
            since: now,
            phase_started: now,
            previous: None,
            merged: Some(StreamedSearch::new(indexers.clone())),
            matched_indexers: None,
            schedule: Default::default(),
            other_episodes: 0,
        };
        // Later replies insert before earlier listings in target order.
        let mut replies = indexers.into_iter().rev().zip(replies);
        std::array::from_fn(|_| {
            let (indexer, releases) = replies.next().unwrap_or_else(|| unreachable!());
            let answer = IndexerAnswer {
                indexer,
                releases,
                error: None,
                skipped: 0,
            };
            if let Some(merged) = searching.merged.as_mut() {
                merged.add(AnalyzedAnswer::prepare(answer, None, None, || false).unwrap());
            }
            searching.outcome().unwrap_or_else(|| unreachable!())
        })
    }

    fn titles(model: &RowModel) -> Vec<&str> {
        model.rows().map(|row| row.release.title.as_str()).collect()
    }

    fn model() -> RowModel {
        let mut model = RowModel::new(10, true);
        model.set_clock(Box::new(|| time::macros::date!(2026 - 10 - 23)));
        model
    }

    #[test]
    fn live_ranking_matches_the_launch_ranking_in_either_mode() {
        use crate::models::ConfigDefaults;
        use crate::results::{LaunchFilters, filter_results};
        use crate::tui::state::ModeFilters;
        let releases = vec![
            release("Alpha (2024) 2160p FRENCH", "foreign", 50, None),
            release("Beta (2024) 1080p", "english", 6, None),
        ];
        let (foreign, english) = ("Alpha (2024) 2160p FRENCH", "Beta (2024) 1080p");
        // Only search's automatic sort ranks English audio first.
        for (browse, chosen, first) in [
            (false, None, english),
            (true, None, foreign),
            (false, Some(SortOrder::Quality), foreign),
            (true, Some(SortOrder::Quality), foreign),
        ] {
            let flags = ConfigDefaults {
                sort_order: chosen,
                english_only: Some(false),
                ..Default::default()
            };
            let config = ConfigDefaults::default();
            let cli = LaunchFilters::resolve(&flags, &config, browse, false, None);
            let kept = filter_results(&releases, &cli.filters, Overlays::default()).kept;
            let expected: Vec<_> = kept.iter().map(|&i| releases[i].title.as_str()).collect();
            assert_eq!(expected[0], first, "browse={browse} sort={chosen:?}");
            // The TUI launched in the other mode, then switched to this one.
            let launch = LaunchFilters::resolve(&flags, &config, !browse, true, None);
            let mut modes = ModeFilters::new(TuiFilters::from_launch(&launch, false), !browse);
            modes.switch(browse);
            let request = SearchRequest::new("", browse, None, None);
            modes.live_mut().derive_automatic(&request);
            assert_eq!(modes.live().effective, cli.filters);
            let mut view = model();
            let snapshot = SearchOutcome::new(request, releases.clone(), None);
            view.derive(Some(snapshot), modes.live());
            assert_eq!(titles(&view), expected, "browse={browse} sort={chosen:?}");
        }
    }

    #[test]
    fn automatic_quality_promotes_title_and_year_without_filtering_or_changing_cli_positions() {
        use crate::models::ConfigDefaults;
        use crate::results::{LaunchFilters, filter_results};

        let titles_by_quality = [
            "The.Man.from.Toronto.2022.2160p",
            "The.Girl.From.Plainville.S01.1080p",
            "From.2023.S01E03.1080p",
            "From.2022.S01E02.1080p",
            "FROM 2022 S01E03 720p",
            "From.2022.S01E04.2160p.BluRay.FRENCH",
        ];
        let releases: Vec<_> = titles_by_quality
            .iter()
            .enumerate()
            .map(|(i, t)| Release {
                size_bytes: Some((10u64 << 30).into()),
                ..release(t, &i.to_string(), 20 - i as u64, None)
            })
            .collect();
        let launch = LaunchFilters::resolve(
            &ConfigDefaults::default(),
            &ConfigDefaults::default(),
            false,
            false,
            None,
        );
        let cli = filter_results(&releases, &launch.filters, Overlays::default());
        assert_eq!(cli.kept, [0, 1, 2, 3, 4, 5]);
        let mut filters = TuiFilters::from_launch(&launch, false);
        let mut snapshot = SearchOutcome::new(
            SearchRequest::new("From (2022)", false, None, None),
            releases,
            None,
        );
        let mut view = model();
        view.derive(Some(snapshot.clone()), &filters);
        let order = |indices: [usize; 6]| indices.map(|i| titles_by_quality[i]);
        assert_eq!(titles(&view), order([3, 4, 0, 1, 2, 5]));
        assert!(view.hidden_reasons.is_empty());
        assert!(view.set_selected(0, true));
        filters.set_sort(Some(SortOrder::Quality), snapshot.request.browse);
        view.derive(Some(snapshot.clone()), &filters);
        assert_eq!(titles(&view), order([5, 0, 1, 2, 3, 4]));
        assert!(view.row(4).unwrap().selected);
        filters.set_sort(None, snapshot.request.browse);
        snapshot.request.query = "From [2023]".into();
        view.derive(Some(snapshot.clone()), &filters);
        assert_eq!(titles(&view), order([2, 0, 1, 3, 4, 5]));
        for query in [
            "From",
            "2022",
            "From 2022",
            "From (2022) S01",
            "From S01 (2022)",
            "Unrelated (2022)",
        ] {
            snapshot.request.query = query.into();
            view.derive(Some(snapshot.clone()), &filters);
            assert_eq!(titles(&view), titles_by_quality, "{query}");
        }
    }

    #[test]
    fn a_year_shaped_title_word_does_not_override_quality() {
        let mut filters = filters();
        filters.effective.sort_order = SortOrder::Quality;
        let titles_by_quality = ["Blade.Runner.2049.2017.2160p", "Blade.Runner.2049.720p"];
        let mut view = model();
        let snapshot = SearchOutcome::new(
            SearchRequest::new("Blade Runner 2049", false, None, None),
            titles_by_quality
                .map(|title| release(title, title, 10, None))
                .into(),
            None,
        );
        view.derive(Some(snapshot), &filters);
        assert_eq!(titles(&view), titles_by_quality);
    }

    #[test]
    fn title_preference_is_bounded_and_requires_an_automatic_quality_search() {
        let mut filters = filters();
        let mut request = SearchRequest::new("From (2022)", false, None, None);
        assert!(filters.preferred_title(&request).is_none()); // seeders
        filters.effective.sort_order = SortOrder::Quality;
        request.browse = true;
        assert!(filters.preferred_title(&request).is_none());
        request.browse = false;
        for query in [
            "From",
            "2022",
            "Wonder Woman 1984",
            "From S01 (2022)",
            "From (2022) S01",
            "From (2022p)",
            "From [1899]",
            "From (2022]",
            "From 2022)",
        ] {
            request.query = query.into();
            assert!(filters.preferred_title(&request).is_none(), "{query}");
        }
        request.query = format!(
            "{} (2022)",
            "a".repeat(crate::titles::TITLE_PARSE_CHARS - 6)
        );
        assert!(filters.preferred_title(&request).is_none());
        request.query = "Café C++ (2022)".into();
        let mut view = model();
        view.derive(
            Some(SearchOutcome::new(
                request,
                vec![
                    release("Café.C.2022.2160p", "wrong", 40, None),
                    release("CAFE\u{301}_C++.[2022].720p", "match", 10, None),
                ],
                None,
            )),
            &filters,
        );
        assert_eq!(
            titles(&view),
            ["CAFE\u{301}_C++.[2022].720p", "Café.C.2022.2160p"]
        );
    }

    #[test]
    fn cached_quality_facts_follow_current_ranking() {
        let mut view = model();
        let mut filters = filters();
        filters.effective.sort_order = SortOrder::Quality;
        let snapshot = outcome(
            vec![
                release("First (2024) 720p", "one", 5, None),
                release("Second (2024) 2160p", "two", 6, None),
            ],
            false,
        );
        view.derive(Some(snapshot.clone()), &filters);
        assert_eq!(titles(&view)[0], "Second (2024) 2160p");
        filters.effective.ranking.resolution_order = vec!["720p"];
        view.derive(Some(snapshot), &filters);
        assert_eq!(titles(&view)[0], "First (2024) 720p");
    }

    #[test]
    fn streamed_reordering_and_replacement_match_cold_derivation() {
        let mut view = model();
        let mut filters = filters();
        filters.set_sort(Some(SortOrder::Quality), true);
        let [first, both] = streamed([
            vec![release("Example (2024) 720p WEB-DL ENG", "one", 5, None)],
            vec![release("Other (2024) 2160p BluRay ENG", "two", 6, None)],
        ]);
        let replacement = outcome(
            vec![
                release("Other (2024) 480p CAM FRENCH", "two", 100, None),
                release("Example (2024) 1080p WEB-DL ENG", "one", 7, None),
            ],
            true,
        );
        for snapshot in [first, both, replacement] {
            filters.derive_automatic(&snapshot.request);
            for english in [false, true] {
                filters.effective.english_only = english;
                view.derive(Some(snapshot.clone()), &filters);
                let mut cold = model();
                cold.derive(Some(snapshot.clone()), &filters);
                assert_eq!(titles(&view), titles(&cold));
                assert_eq!(view.foreign_total, cold.foreign_total);
            }
        }
    }

    // Oracle: test_encode_group_requires_exact_unambiguous_media.
    #[test]
    fn encode_groups_require_exact_unambiguous_media() {
        let cases = [
            ("Show.S01E02.1080p", "show S1E002 720p", true),
            ("Show.S01E01-E03.1080p", "Show.S01E01E02E03.720p", true),
            ("Show.S01E01-E03.1080p", "Show.S01E01E03.720p", false),
            ("Show.S01E01.1080p", "Show.S02E01.720p", false),
            ("Show.S01.1080p", "Show.S01.720p", false),
            (
                "Film.Part.Two.2024.1080p",
                "film part two (2024) 720p",
                true,
            ),
            ("1917.2019.1080p", "1917 (2019) 720p", true),
            ("Movie.2024.1080p", "Movie.2013.720p", false),
            ("Movie.2024.1080p", "Movie.2024.720p.Directors.Cut", false),
            ("News.2024.09.10.1080p", "News.2024.09.10.720p", false),
            ("C++.2024.1080p", "C.2024.720p", false),
        ];
        for (left, right, same) in cases {
            let releases = vec![
                release(left, "release-1", 10, Some(format!("{:040x}", 1))),
                release(right, "release-2", 10, Some(format!("{:040x}", 2))),
            ];
            let mut model = model();
            model.derive(Some(outcome(releases, true)), &browse_filters());
            if same {
                assert_eq!(model.len(), 1, "{left} / {right}");
                assert!(model.toggle_group(0));
            }
            let mut shown = titles(&model);
            shown.sort_unstable();
            let mut expected = vec![left, right];
            expected.sort_unstable();
            assert_eq!(shown, expected, "{left} / {right}");
        }
    }

    // Oracle: test_conflicting_claims_at_same_target_do_not_share_pick.
    #[test]
    fn conflicting_claims_at_same_target_do_not_share_a_pick() {
        let mut first = release(
            "Fixture Film 2024 1080p",
            "fixture-target",
            10,
            Some("a".repeat(40)),
        );
        first.magnet_url = Some(format!("magnet:?xt=urn:btih:{}", "b".repeat(40)));
        let mut second = first.clone();
        second.info_hash = Some("c".repeat(40));
        second.seeders = Some(80u64.into());
        let outcome = outcome(vec![first.clone(), second.clone()], true);
        let filters = browse_filters();
        let mut model = model();
        model.derive(Some(outcome.clone()), &filters);
        let shown: Vec<_> = model.rows().map(|row| (*row.release).clone()).collect();
        assert!(shown == [second, first.clone()]);
        assert!(model.set_selected(1, true));
        model.derive(Some(outcome), &filters);
        let picked: Vec<_> = model
            .picked()
            .into_iter()
            .map(|row| (*row.release).clone())
            .collect();
        assert!(picked == [first]);
    }

    // Oracle: test_row_model_caches_raw_pack_and_episode_availability.
    #[test]
    fn packs_and_episodes_are_noted_before_filters() {
        let titles = [
            "Fixture.Show.S01.1080p",
            "Fixture.Show.S01E01.1080p",
            "Another.Movie.2024",
        ];
        let releases: Vec<_> = titles
            .iter()
            .enumerate()
            .map(|(i, title)| release(title, &format!("g{i}"), 10, None))
            .collect();
        let mut filters = filters();
        filters.effective.title_contains = "no match".into();
        let mut model = model();
        let full = SearchOutcome::new(
            SearchRequest::new("show", false, None, None),
            releases.clone(),
            None,
        );
        model.derive(Some(full.clone()), &filters);
        assert!(model.has_packs_and_episodes && model.is_empty());
        model.derive(Some(outcome(releases[..1].to_vec(), false)), &filters);
        assert!(!model.has_packs_and_episodes);
        model.derive(Some(full), &filters);
        model.derive(None, &filters);
        assert!(!model.has_packs_and_episodes && model.prepared().is_none());
    }

    #[test]
    fn row_cap_counts_all_encodes_in_excluded_groups() {
        let releases = vec![
            release("Other Film 2024 1080p WEB-DL", "top", 100, None),
            release("Fixture Film 2024 1080p WEB-DL x264-BEST", "a", 80, None),
            release("Fixture Film 2024 720p WEB-DL x265-ALT", "b", 40, None),
        ];
        let mut model = RowModel::new(1, true);
        model.derive(Some(outcome(releases, false)), &filters());
        assert_eq!(model.len(), 1);
        assert_eq!(model.folded_count(), 0);
        assert_eq!(model.hidden_reasons, ["2 over row cap (+)"]);
    }

    #[test]
    fn group_expands_past_the_cap_and_keeps_the_exact_pick() {
        let releases = vec![
            release(
                "Fixture Film 2024 1080p WEB-DL x264-BEST",
                "encode-1",
                80,
                Some(format!("{:040x}", 1)),
            ),
            release(
                "Fixture Film 2024 720p WEB-DL x265-ALT",
                "encode-2",
                40,
                Some(format!("{:040x}", 2)),
            ),
            release(
                "Other Film 2024 1080p WEB-DL x264-OTHER",
                "encode-3",
                60,
                Some(format!("{:040x}", 3)),
            ),
        ];
        // A dominant non-browse group (>50% of displayed rows) opens by default.
        let outcome = outcome(releases.clone(), false);
        let mut model = RowModel::new(2, true);
        let filters = filters();
        model.derive(Some(outcome.clone()), &filters);
        assert_eq!(
            titles(&model),
            [&releases[0].title, &releases[1].title, &releases[2].title]
        );
        let head = model.row(0).cloned();
        assert!(
            head.as_ref()
                .is_some_and(|h| h.group_size == 2 && h.expanded)
        );
        assert_eq!(model.folded_count(), 0);
        assert_eq!(
            model.row(1).map(|r| (r.position, r.alternate_number)),
            Some((2, 1))
        );
        assert!(model.set_selected(1, true));
        // Pressing `z` folds the auto-expanded group and keeps the alternate's pick.
        assert!(model.toggle_group(0) && model.len() == 2);
        assert_eq!(titles(&model), [&releases[0].title, &releases[2].title]);
        assert_eq!(model.folded_count(), 1);
        assert_eq!(
            model.row(0).map(|r| (r.selected, r.folded_picks)),
            Some((false, 1))
        );
        let picked: Vec<_> = model
            .picked()
            .iter()
            .map(|r| r.release.title.clone())
            .collect();
        assert_eq!(picked, [releases[1].title.clone()]);
        // The alternate's anchor follows it into the folded group's head.
        model.toggle_group(0);
        let anchor = model.anchor(1);
        model.toggle_group(0);
        assert_eq!(model.anchor_index(anchor.as_ref()), 0);
        let batch: Vec<ResultRow> = model.picked().into_iter().cloned().collect();
        assert_eq!(model.finish_picks(&batch), vec![0]);
        assert!(model.picked().is_empty() && !model.has_marks());
        assert_eq!(model.row(0).map(|r| r.folded_picks), Some(0));
    }

    #[test]
    fn default_shows_all_rows_while_manual_cap_and_bump_limit_display() {
        let releases: Vec<_> = (0..6u64)
            .map(|i| {
                release(
                    &format!("Distinct{i} 2024 1080p"),
                    &format!("g{i}"),
                    100 - i,
                    Some(format!("{i:040x}")),
                )
            })
            .collect();
        let outcome = outcome(releases, true);
        let filters = browse_filters();
        // Default TUI shows all rows (no viewport cap).
        let mut model = RowModel::new(2, false);
        model.derive(Some(outcome.clone()), &filters);
        assert_eq!(model.len(), 6);
        assert_eq!(model.show_limit, 6);
        assert!(model.hidden_reasons.is_empty());
        assert!(model.bump_show(1).is_none());
        // Pressing `-` establishes an explicit cap and reports hidden rows.
        assert_eq!(model.bump_show(-2), Some(6));
        assert!(model.show_manual && model.show_limit == 4);
        model.derive(Some(outcome.clone()), &filters);
        assert_eq!(model.len(), 4);
        assert_eq!(model.hidden_reasons, ["2 over row cap (+)"]);
        assert_eq!(model.bump_show(2), Some(6));
        assert!(model.bump_show(1).is_none());
        assert_eq!(model.bump_show(-10), Some(6));
        assert_eq!(model.show_limit, 1);
    }

    #[test]
    fn hidden_reasons_show_largest_first_and_break_ties_in_pipeline_order() {
        let mut usenet = release("Usenet Film 2024 1080p", "u", 0, None);
        usenet.protocol = ReleaseProtocol::Usenet;
        let releases = vec![
            release("Film.2024.1080p", "a", 50, Some("a".repeat(40))),
            release("Film.2024.720p", "b", 2, None),
            release("Film.2024.720p.rar", "c", 40, None),
            release("Film.2024.480p.rar", "d", 40, None),
            usenet,
        ];
        let mut filters = TuiFilters::new(
            ProtocolFilter::Torrent,
            SortOrder::Seeders,
            5u64.into(),
            None,
        );
        filters.effective.english_only = false;
        let mut model = model();
        model.derive(Some(outcome(releases, false)), &filters);
        assert_eq!(
            model.hidden_reasons,
            ["2 suspect", "1 non-torrent", "1 under 5 seeders"]
        );
        assert_eq!((model.suspect_total, model.suspect_hidden), (2, 2));
        assert_eq!(model.prepared().map(|p| p.received_count), Some(5));
    }

    #[test]
    fn cursor_follows_exact_listing_and_top_stays_unless_picked() {
        let low = release("Low 2024 1080p", "low", 10, Some("1".repeat(40)));
        let high = release("High 2024 1080p", "high", 90, Some("2".repeat(40)));
        let [first, both] = streamed([vec![low], vec![high]]);
        let mut model = model();
        let filters = filters();
        model.derive(Some(first.clone()), &filters);
        let anchor = model.anchor(0);
        // A streamed better row: the untouched top cursor stays on top.
        model.derive(Some(both.clone()), &filters);
        assert_eq!(model.anchor_index(keep_top(anchor.clone(), 0).as_ref()), 0);
        // A moved (or picked) cursor follows its release.
        assert_eq!(model.anchor_index(anchor.as_ref()), 1);
        model.derive(Some(first), &filters);
        assert!(model.set_selected(0, true));
        let picked = model.anchor(0);
        model.derive(Some(both), &filters);
        assert_eq!(model.anchor_index(keep_top(picked, 0).as_ref()), 1);
    }

    #[test]
    fn dominant_search_group_auto_expands_while_balanced_and_browse_stay_folded() {
        let balanced = vec![
            release(
                "Alpha Film 2024 1080p",
                "a1",
                80,
                Some(format!("{:040x}", 1)),
            ),
            release(
                "Alpha Film 2024 720p",
                "a2",
                40,
                Some(format!("{:040x}", 2)),
            ),
            release(
                "Beta Film 2024 1080p",
                "b1",
                70,
                Some(format!("{:040x}", 3)),
            ),
            release("Beta Film 2024 720p", "b2", 30, Some(format!("{:040x}", 4))),
        ];
        let filters = filters();
        // Balanced 2+2 search groups are neither >50%, so both stay folded.
        let mut balanced_model = model();
        balanced_model.derive(Some(outcome(balanced, false)), &filters);
        assert_eq!(balanced_model.len(), 2);
        assert_eq!(balanced_model.folded_count(), 2);

        // Dominant 3-of-4 group stays folded in browse mode, but auto-expands in search.
        let dominant = vec![
            release(
                "Dune Part Two 2024 2160p",
                "d1",
                90,
                Some(format!("{:040x}", 1)),
            ),
            release(
                "Dune Part Two 2024 1080p",
                "d2",
                70,
                Some(format!("{:040x}", 2)),
            ),
            release(
                "Dune Part Two 2024 720p",
                "d3",
                50,
                Some(format!("{:040x}", 3)),
            ),
            release("Dune 2021 1080p", "o1", 60, Some(format!("{:040x}", 4))),
        ];
        let mut browse_model = model();
        browse_model.derive(Some(outcome(dominant.clone(), true)), &browse_filters());
        assert_eq!(browse_model.len(), 2);
        assert_eq!(browse_model.folded_count(), 2);

        let mut search_model = model();
        let search_out = outcome(dominant, false);
        search_model.derive(Some(search_out.clone()), &filters);
        assert_eq!(search_model.len(), 4);
        assert_eq!(search_model.folded_count(), 0);
        // Manual collapse persists across re-derives until reset_view().
        assert!(search_model.toggle_group(0));
        assert_eq!(search_model.len(), 2);
        search_model.derive(Some(search_out.clone()), &filters);
        assert_eq!(search_model.len(), 2);
        search_model.reset_view();
        search_model.derive(Some(search_out), &filters);
        assert_eq!(search_model.len(), 4);
    }

    #[test]
    fn library_hidden_title_excludes_content_surviving_via_unmatched_mirror() {
        let root = tempfile::tempdir().unwrap();
        let movies = root.path().join("Movies");
        std::fs::create_dir_all(movies.join("Alpha Film (2024)")).unwrap();
        std::fs::create_dir_all(movies.join("Beta Film (2024)")).unwrap();
        let scan =
            crate::library::LibraryScan::new(crate::library::LibraryIndex::scan(&movies), None);
        let shared_hash = "1".repeat(40);
        // Alpha Film (2024) has a second mirror with the same hash whose title
        // does not match the library, so that content survives in `kept` and is
        // NOT actually hidden. Only Beta Film (2024) and one Alpha Film (2024)
        // without an unmatched mirror are hidden (1 vs 1 = no strict majority).
        let releases = vec![
            release(
                "Alpha.Film.2024.2160p.WEB-DL",
                "a1",
                90,
                Some(shared_hash.clone()),
            ),
            release(
                "Unmatched.Alias.2024.2160p.WEB-DL",
                "a2",
                50,
                Some(shared_hash),
            ),
            release(
                "Alpha.Film.2024.1080p.WEB-DL",
                "a3",
                70,
                Some("2".repeat(40)),
            ),
            release(
                "Beta.Film.2024.1080p.WEB-DL",
                "b1",
                60,
                Some("3".repeat(40)),
            ),
        ];
        let mut model = model();
        model.library = Some(Arc::new(scan));
        let mut filters = filters();
        filters.hide_in_library = true;
        model.derive(Some(outcome(releases, false)), &filters);
        assert_eq!(model.library_hidden, 2);
        assert_eq!(model.len(), 1);
        assert!(model.library_hidden_dominant());
        // Neither Alpha nor Beta has >50% of the 2 actually-hidden releases.
        assert_eq!(model.library_hidden_title, None);
    }

    #[test]
    fn duplicate_exclusion_label_uses_singular_for_one_duplicate() {
        let shared = "a".repeat(40);
        let mut model = model();
        model.derive(
            Some(outcome(
                vec![
                    release("Film.2024.1080p.WEB-DL-ONE", "g1", 80, Some(shared.clone())),
                    release("Film.2024.1080p.WEB-DL-ONE", "g2", 40, Some(shared)),
                ],
                false,
            )),
            &filters(),
        );
        assert_eq!(model.hidden_reasons, vec!["1 duplicate"]);
    }

    #[test]
    fn single_item_exclusion_labels_use_singular_wording() {
        let mut model = model();
        let mut f = filters();
        f.effective.min_seeders = 1.into();
        f.effective.resolution = ["2160p".to_owned()].into_iter().collect();
        f.kind_explicit = true;
        let outcome = SearchOutcome::new(
            SearchRequest::new("Fixture Show S01", false, None, None),
            vec![
                release("Fixture.Show.S01E01.2160p.WEB-DL-ONE", "g1", 10, None),
                release("Fixture.Show.S01E02.1080p.WEB-DL-TWO", "g2", 10, None),
                release("Fixture.Show.S02E01.2160p.WEB-DL-THREE", "g3", 10, None),
                release("Fixture.Show.S01E03.2160p.WEB-DL-FOUR", "g4", 0, None),
            ],
            None,
        );
        f.derive_automatic(&outcome.request);
        model.derive(Some(outcome), &f);
        assert_eq!(
            model.hidden_reasons,
            vec!["1 under 1 seeder", "1 other season", "1 other resolution"]
        );
    }
}
