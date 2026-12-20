//! Shared CLI/TUI exclusion pipeline. Indices refer to the original response,
//! so local sorts and filters never change which listing is selected.
use crate::airdates::ShowSchedule;
use crate::models::{Magnitude, ProtocolFilter, Release, ReleaseProtocol, SortOrder};
use crate::titles::{self, KindFilter};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::{Date, UtcDateTime};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Suspicion {
    Archive(&'static str),
    Unaired(Date),
}
impl Suspicion {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Archive(_) => "archive",
            Self::Unaired(_) => "unaired",
        }
    }
    pub fn describe(&self) -> String {
        match self {
            Self::Archive(t) => format!("archive token “{t}”"),
            Self::Unaired(d) => format!("unaired, airs {d}"),
        }
    }
}
pub fn suspicion(r: &Release, schedule: Option<&ShowSchedule>, today: Date) -> Option<Suspicion> {
    titles::archive_token(&r.title)
        .map(Suspicion::Archive)
        .or_else(|| schedule?.unaired(&r.title, today).map(Suspicion::Unaired))
}

/// Only immutable listing facts belong here. Suspicions, library matches,
/// selection and ordering depend on the current view and must be recomputed.
#[derive(Debug)]
pub struct ListingFacts {
    quality: QualityFacts,
    title_year: Option<titles::TitleYear>,
    foreign: bool,
    seasons: titles::SeasonEvidence,
    pub identity: Option<titles::EncodeIdentity>,
    pub kind: titles::Kind,
    pub pack: Option<titles::ComparablePack>,
}

impl ListingFacts {
    /// Parse once for repeated filtering or grouping. One-shot listings
    /// instead compute only the evidence needed by each active rule.
    pub fn analyze(title: &str) -> Self {
        Self::from_tokens(title, &titles::quality_tokens(title))
    }

    pub(crate) fn from_tokens(title: &str, tokens: &[titles::QualityToken]) -> Self {
        let kind = titles::release_kind(title);
        Self {
            quality: QualityFacts::parse(title),
            pack: (kind == titles::Kind::Pack)
                .then(|| titles::comparable_pack(title, tokens))
                .flatten(),
            title_year: titles::TitleYear::release(title),
            foreign: titles::language_evidence(title).foreign_audio(),
            seasons: titles::SeasonEvidence::parse(title),
            identity: titles::encode_from_tokens(title, tokens),
            kind,
        }
    }

    pub fn labels(&self) -> &titles::QualityLabels {
        &self.quality.labels
    }
}

#[derive(Debug)]
struct QualityFacts {
    labels: titles::QualityLabels,
    upscaled: bool,
    yts: bool,
    episode: bool,
}

impl QualityFacts {
    fn parse(title: &str) -> Self {
        Self {
            labels: titles::quality_labels(title),
            upscaled: titles::upscaled(title),
            yts: titles::title_tokens(title)
                .iter()
                .any(|t| t == "yts" || t == "yify"),
            episode: titles::has_episode_marker(title),
        }
    }

    fn rank(&self, r: &Release, prefs: &titles::Ranking) -> [usize; 9] {
        let label = |key| self.labels.get(key).copied().unwrap_or("");
        let preferred =
            |order: &[&str], defaults: &BTreeMap<&str, u8>, value: &str, unknown: u8| {
                // Listed labels outrank every stock rank; the rest keep their ties.
                order
                    .iter()
                    .rev()
                    .position(|&item| item == value)
                    .map_or_else(
                        || usize::from(*defaults.get(value).unwrap_or(&unknown)),
                        |i| usize::from(u8::MAX) + 1 + i,
                    )
            };
        let small =
            prefs.below_movie_floor(label("resolution"), r.size_bytes.as_ref()) && !self.episode;
        [
            usize::from(label("source") != "CAM/TS"),
            preferred(
                &prefs.resolution_order,
                &titles::RESOLUTION_RANK,
                label("resolution"),
                0,
            ),
            usize::from(!small),
            usize::from(!self.upscaled),
            usize::from(*titles::SOURCE_RANK.get(label("source")).unwrap_or(&0)),
            usize::from(titles::hdr_rank(&self.labels)),
            preferred(&prefs.codec_order, &titles::CODEC_RANK, label("codec"), 1),
            usize::from(*titles::AUDIO_RANK.get(label("audio")).unwrap_or(&0)),
            usize::from(!prefs.penalize_yts || !self.yts),
        ]
    }
}

fn rank(
    indices: &mut [usize],
    releases: &[&Release],
    filters: &Filters,
    facts: Option<&[&ListingFacts]>,
    preferred_title: Option<&titles::TitleYear>,
) {
    match filters.sort_order {
        SortOrder::Prowlarr => (),
        SortOrder::Quality => indices.sort_by_cached_key(|&i| {
            let r = releases[i];
            Reverse((
                preferred_title.is_some_and(|title| {
                    facts.map_or_else(
                        || titles::TitleYear::release(&r.title).as_ref() == Some(title),
                        |facts| facts[i].title_year.as_ref() == Some(title),
                    )
                }),
                facts.map_or_else(
                    || QualityFacts::parse(&r.title).rank(r, &filters.ranking),
                    |facts| facts[i].quality.rank(r, &filters.ranking),
                ),
                r.seeders.as_ref(),
                r.published.unwrap_or(UtcDateTime::UNIX_EPOCH),
            ))
        }),
        SortOrder::Seeders => indices.sort_by_key(|&i| {
            let r = releases[i];
            Reverse((
                r.seeders.as_ref(),
                r.published.unwrap_or(UtcDateTime::UNIX_EPOCH),
            ))
        }),
        SortOrder::Newest => indices.sort_by_key(|&i| {
            let r = releases[i];
            Reverse((r.published, r.seeders.as_ref()))
        }),
        SortOrder::Oldest => indices.sort_by_key(|&i| {
            let r = releases[i];
            (
                r.published.is_none(),
                r.published,
                Reverse(r.seeders.as_ref()),
            )
        }),
        SortOrder::Largest => indices.sort_by_key(|&i| {
            let r = releases[i];
            Reverse((
                r.size_bytes.as_ref(),
                r.seeders.as_ref(),
                r.published.unwrap_or(UtcDateTime::UNIX_EPOCH),
            ))
        }),
        SortOrder::Smallest => indices.sort_by_key(|&i| {
            let r = releases[i];
            (
                r.size_bytes.is_none(),
                r.size_bytes.as_ref(),
                Reverse(r.seeders.as_ref()),
            )
        }),
        SortOrder::Title => indices.sort_by_cached_key(|&i| {
            let r = releases[i];
            (titles::casefold(&r.title), Reverse(r.seeders.as_ref()))
        }),
        SortOrder::Indexer => indices.sort_by_cached_key(|&i| {
            let r = releases[i];
            (titles::casefold(&r.indexer), titles::casefold(&r.title))
        }),
    }
}

/// Applied values for one result set. Draft text and the origin of a
/// preference (automatic or explicit) aren't part of filtering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filters {
    pub ranking: titles::Ranking,
    pub protocol_filter: ProtocolFilter,
    pub sort_order: SortOrder,
    pub min_seeders: Magnitude,
    pub max_size_bytes: Option<Magnitude>,
    pub prefer_english: bool,
    pub title_contains: String,
    pub season: Option<u32>,
    pub hide_suspect: bool,
    pub english_only: bool,
    pub kind: KindFilter,
    pub resolution: BTreeSet<String>,
}
impl Default for Filters {
    fn default() -> Self {
        Self {
            protocol_filter: ProtocolFilter::Torrent,
            sort_order: SortOrder::Quality,
            min_seeders: crate::models::DEFAULT_MIN_SEEDERS.into(),
            max_size_bytes: None,
            ranking: Default::default(),
            prefer_english: false,
            title_contains: String::new(),
            season: None,
            hide_suspect: true,
            english_only: false,
            kind: KindFilter::All,
            resolution: BTreeSet::new(),
        }
    }
}

impl Filters {
    /// A chosen sort is sticky. Only automatic search promotes English
    /// audio, even if an explicit choice would yield the same sort order.
    pub(crate) fn resolve_sort(&mut self, chosen: Option<SortOrder>, browse: bool) {
        self.sort_order = chosen
            .unwrap_or_else(|| crate::models::default_sort_order(self.protocol_filter, browse));
        self.prefer_english = chosen.is_none() && !browse;
    }
}

/// Resolve an explicit launch flag before its TOML default. Only a chosen
/// sort is sticky across TUI mode changes; an implicit sort follows the mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchFilters {
    pub filters: Filters,
    pub categories: Option<Vec<Magnitude>>,
    pub sort_explicit: bool,
    pub hide_in_library: bool,
    pub season_only: bool,
}

impl LaunchFilters {
    pub fn resolve(
        flags: &crate::models::ConfigDefaults,
        config: &crate::models::ConfigDefaults,
        browse: bool,
        tui: bool,
        kind: Option<KindFilter>,
    ) -> Self {
        let protocol_filter = flags
            .protocol_filter
            .or(config.protocol_filter)
            .unwrap_or(ProtocolFilter::Torrent);
        let sort = flags.sort_order.or(config.sort_order);
        let mut filters = Filters {
            protocol_filter,
            ranking: config.ranking.clone(),
            min_seeders: flags
                .min_seeders
                .as_ref()
                .or(config.min_seeders.as_ref())
                .cloned()
                .unwrap_or_else(|| crate::models::DEFAULT_MIN_SEEDERS.into()),
            max_size_bytes: flags
                .max_size_bytes
                .as_ref()
                .or(config.max_size_bytes.as_ref())
                .cloned(),
            resolution: flags
                .resolution
                .as_ref()
                .or(config.resolution.as_ref())
                .cloned()
                .unwrap_or_default(),
            english_only: flags.english_only.or(config.english_only).unwrap_or(tui),
            hide_suspect: flags.hide_suspect.or(config.hide_suspect).unwrap_or(true),
            kind: kind.unwrap_or(KindFilter::All),
            ..Filters::default()
        };
        filters.resolve_sort(sort, browse);
        Self {
            filters,
            categories: flags
                .categories
                .as_ref()
                .or(config.categories.as_ref())
                .cloned(),
            sort_explicit: sort.is_some(),
            hide_in_library: config.hide_in_library.unwrap_or(true),
            season_only: config.season_only.unwrap_or(true),
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExclusionReason {
    Protocol,
    Seeders,
    Size,
    Duplicate,
    Title,
    Season,
    Suspect,
    English,
    Kind,
    Resolution,
    Library,
}

pub type SuspectCheck<'a> = dyn Fn(&Release) -> Option<Suspicion> + 'a;

/// Flags may be needed for display even when the row is not hidden.
#[derive(Default)]
pub struct Overlays<'a> {
    pub suspect: Option<&'a SuspectCheck<'a>>,
    pub in_library: Option<&'a dyn Fn(&Release) -> bool>,
    pub prefer_listing: Option<&'a dyn Fn(&Release) -> bool>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct FilteredResults {
    pub kept: Vec<usize>,
    pub unhidden: Vec<usize>,
    /// Representatives from `unhidden` whose content lost its last eligible mirror to `Library`.
    pub library_hidden_rows: Vec<usize>,
    pub hidden: BTreeMap<ExclusionReason, usize>,
    pub flags: Vec<Option<Suspicion>>,
    pub received_count: usize,
    pub filtered_count: usize,
    pub deduplicated_count: usize,
    pub suspect_total: usize,
    pub foreign_total: usize,
}
impl FilteredResults {
    pub fn count(&self, reason: ExclusionReason) -> usize {
        self.hidden.get(&reason).copied().unwrap_or(0)
    }
    pub fn displayed(&self, show: usize) -> &[usize] {
        &self.kept[..self.kept.len().min(show)]
    }
}
/// Before identity is assigned, count excluded rows. Afterward each reason
/// counts only content for which it removed the *last* eligible mirror.
struct Candidates {
    rows: Vec<usize>,
    hidden: BTreeMap<ExclusionReason, usize>,
    content: Option<Vec<usize>>,
    distinct: usize,
}
impl Candidates {
    fn exclude(&mut self, reason: ExclusionReason, test: impl Fn(usize) -> bool) {
        let before = self.rows.len();
        self.rows.retain(|&i| !test(i));
        let mut count = before - self.rows.len();
        if count > 0
            && let Some(keys) = &self.content
        {
            let now = self
                .rows
                .iter()
                .map(|&i| keys[i])
                .collect::<HashSet<_>>()
                .len();
            count = self.distinct - now;
            self.distinct = now;
        }
        self.hidden.insert(reason, count);
    }
    fn identify(&mut self, releases: &[&Release]) {
        let mut matched = HashMap::new();
        let mut keys = vec![0; releases.len()];
        for &i in &self.rows {
            keys[i] = releases[i]
                .content_key()
                .map(|k| *matched.entry(k).or_insert(i))
                .unwrap_or(i);
        }
        self.distinct = self
            .rows
            .iter()
            .map(|&i| keys[i])
            .collect::<HashSet<_>>()
            .len();
        self.hidden
            .insert(ExclusionReason::Duplicate, self.rows.len() - self.distinct);
        self.content = Some(keys);
    }
    fn key(&self, i: usize) -> usize {
        self.content.as_ref().map_or(i, |keys| keys[i])
    }
    fn representatives(
        &self,
        releases: &[&Release],
        prefer: Option<&dyn Fn(&Release) -> bool>,
    ) -> Vec<usize> {
        let mut winners = HashMap::new();
        for (order, &i) in self.rows.iter().enumerate() {
            let r = releases[i];
            let priority = (
                r.can_grab(),
                prefer.is_some_and(|test| test(r)),
                Reverse(order),
            );
            let current = winners.entry(self.key(i)).or_insert((priority, i));
            if priority > current.0 {
                *current = (priority, i)
            }
        }
        self.rows
            .iter()
            .copied()
            .filter(|&i| winners.get(&self.key(i)).is_some_and(|&(_, j)| i == j))
            .collect()
    }
}
pub fn filter_results(
    releases: &[Release],
    f: &Filters,
    overlays: Overlays<'_>,
) -> FilteredResults {
    filter_listings(&releases.iter().collect::<Vec<_>>(), f, overlays)
}

/// [`filter_results`] over borrowed releases, for callers that keep their
/// listings in separately owned batches (a streaming search) rather than one
/// contiguous list.
pub fn filter_listings(
    releases: &[&Release],
    f: &Filters,
    overlays: Overlays<'_>,
) -> FilteredResults {
    filter_with_facts(releases, f, overlays, None, None)
}

/// Streaming callers supply the immutable facts in the same order as the releases.
pub(crate) fn filter_with_facts(
    releases: &[&Release],
    f: &Filters,
    overlays: Overlays<'_>,
    facts: Option<&[&ListingFacts]>,
    preferred_title: Option<&titles::TitleYear>,
) -> FilteredResults {
    use ExclusionReason::*;
    let mut c = Candidates {
        rows: (0..releases.len()).collect(),
        hidden: BTreeMap::new(),
        content: None,
        distinct: 0,
    };
    c.exclude(Protocol, |i| {
        !f.protocol_filter.matches(releases[i].protocol)
    });
    c.exclude(Seeders, |i| {
        let r = releases[i];
        r.protocol == ReleaseProtocol::Torrent
            && r.seeders.as_ref().is_some_and(|n| n < &f.min_seeders)
    });
    c.exclude(Size, |i| {
        f.max_size_bytes
            .as_ref()
            .is_some_and(|max| releases[i].size_bytes.as_ref().is_none_or(|n| n > max))
    });
    let filtered_count = c.rows.len();
    c.identify(releases);
    let deduplicated_count = c.distinct;
    let needle = titles::casefold(f.title_contains.trim());
    c.exclude(Title, |i| {
        !needle.is_empty() && !titles::casefold(&releases[i].title).contains(&needle)
    });
    c.exclude(Season, |i| {
        f.season.is_some_and(|s| {
            !facts.map_or_else(
                || titles::keeps_season(&releases[i].title, s),
                |facts| facts[i].seasons.keeps(s),
            )
        })
    });
    let mut flags = vec![None; releases.len()];
    for &i in &c.rows {
        flags[i] = overlays.suspect.and_then(|flag| flag(releases[i]))
    }
    let suspect_total = c
        .rows
        .iter()
        .filter(|&&i| flags[i].is_some())
        .map(|&i| c.key(i))
        .collect::<HashSet<_>>()
        .len();
    c.exclude(Suspect, |i| f.hide_suspect && flags[i].is_some());
    let mut foreign = HashSet::new();
    for &i in &c.rows {
        let foreign_audio = || titles::language_evidence(&releases[i].title).foreign_audio();
        if facts.map_or_else(foreign_audio, |facts| facts[i].foreign) {
            foreign.insert(i);
        }
    }
    let foreign_total = foreign
        .iter()
        .map(|&i| c.key(i))
        .collect::<HashSet<_>>()
        .len();
    c.exclude(English, |i| f.english_only && foreign.contains(&i));
    c.exclude(Kind, |i| {
        !facts.map_or_else(
            || titles::keeps_kind(&releases[i].title, f.kind),
            |facts| f.kind.keeps(facts[i].kind),
        )
    });
    c.exclude(Resolution, |i| {
        !f.resolution.is_empty()
            && facts
                .map_or_else(
                    || {
                        titles::quality_labels(&releases[i].title)
                            .get("resolution")
                            .copied()
                    },
                    |facts| facts[i].quality.labels.get("resolution").copied(),
                )
                .is_none_or(|r| !f.resolution.contains(r))
    });
    rank(&mut c.rows, releases, f, facts, preferred_title);
    if f.prefer_english && f.ranking.prefer_english {
        c.rows.sort_by_key(|i| foreign.contains(i));
    }
    let unhidden = c.representatives(releases, overlays.prefer_listing);
    let (kept, library_hidden_rows) = if let Some(test) = overlays.in_library {
        c.exclude(Library, |i| test(releases[i]));
        let kept = c.representatives(releases, overlays.prefer_listing);
        let kept_keys: HashSet<_> = kept.iter().map(|&i| c.key(i)).collect();
        let hidden_rows = unhidden
            .iter()
            .copied()
            .filter(|&i| !kept_keys.contains(&c.key(i)))
            .collect();
        (kept, hidden_rows)
    } else {
        (unhidden.clone(), Vec::new())
    };
    FilteredResults {
        kept,
        unhidden,
        library_hidden_rows,
        hidden: c.hidden,
        flags,
        received_count: releases.len(),
        filtered_count,
        deduplicated_count,
        suspect_total,
        foreign_total,
    }
}
