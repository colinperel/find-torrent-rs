//! Show schedules, their keyless TVmaze lookup and local air-date checks.

mod cache;
mod fetch;
pub use cache::{SCHEDULE_CACHE_TTL, ScheduleCache};
#[cfg(feature = "terminal")]
pub(crate) use fetch::TvmazeClient;
pub use fetch::{
    AirdatesError, fetch_optional_schedule, fetch_schedule, fetch_schedule_with_retry_after,
};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use time::{Date, OffsetDateTime};

use crate::models::{Magnitude, Release};
use crate::titles::{query_show, release_episodes, title_tokens};

/// Episode identity, ordered by season and then episode number.
/// Schedule coordinates can exceed the fixed-width title grammar.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Episode(pub Magnitude, pub Magnitude);

impl Episode {
    pub fn new(season: u32, number: u32) -> Self {
        Self(u64::from(season).into(), u64::from(number).into())
    }
}

pub fn local_today() -> Date {
    OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .date()
}

#[derive(Debug)]
pub struct EpisodeCoverage {
    pub aired: BTreeSet<Episode>,
    pub complete_seasons: BTreeMap<Magnitude, BTreeSet<Episode>>,
}

/// An immutable schedule snapshot. Clones share the snapshot and its coverage cache.
#[derive(Clone, Debug)]
pub struct ShowSchedule(Arc<ScheduleData>);

#[derive(Debug)]
struct ScheduleData {
    name: String,
    tokens: Vec<String>,
    airdates: BTreeMap<Episode, Date>,
    status: Option<String>,
    known_episodes: BTreeSet<Episode>,
    coverage: Mutex<BTreeMap<Date, Arc<EpisodeCoverage>>>,
}

impl ShowSchedule {
    pub fn new(
        name: impl Into<String>,
        airdates: BTreeMap<Episode, Date>,
        status: Option<String>,
        mut known_episodes: BTreeSet<Episode>,
    ) -> Self {
        let name = name.into();
        let tokens = title_tokens(&name);
        known_episodes.extend(airdates.keys().cloned());
        Self(Arc::new(ScheduleData {
            name,
            tokens,
            airdates,
            status,
            known_episodes,
            coverage: Mutex::default(),
        }))
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn tokens(&self) -> &[String] {
        &self.0.tokens
    }

    pub fn status(&self) -> Option<&str> {
        self.0.status.as_deref()
    }

    pub fn airdates(&self) -> &BTreeMap<Episode, Date> {
        &self.0.airdates
    }

    pub fn known_episodes(&self) -> &BTreeSet<Episode> {
        &self.0.known_episodes
    }

    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Aired regular episodes and seasons whose every known episode has aired.
    pub fn episode_coverage(&self, today: Date) -> Arc<EpisodeCoverage> {
        let mut cache = self
            .0
            .coverage
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        cache
            .entry(today)
            .or_insert_with(|| {
                let aired = self
                    .airdates()
                    .range(Episode::new(1, 0)..)
                    .filter(|&(_, day)| *day <= today)
                    .map(|(ep, _)| ep.clone())
                    .collect::<BTreeSet<_>>();
                let mut seasons = BTreeMap::<Magnitude, BTreeSet<Episode>>::new();
                for ep in self.known_episodes().range(Episode::new(1, 0)..) {
                    seasons.entry(ep.0.clone()).or_default().insert(ep.clone());
                }
                seasons.retain(|_, episodes| episodes.is_subset(&aired));
                Arc::new(EpisodeCoverage {
                    aired,
                    complete_seasons: seasons,
                })
            })
            .clone()
    }

    /// A release is unaired only if every named episode is known and more than a day away.
    pub fn unaired(&self, title: &str, today: Date) -> Option<Date> {
        let (tokens, season, episodes) = release_episodes(title)?;
        if tokens != self.tokens() {
            return None;
        }
        let mut first = None;
        for number in episodes {
            let &day = self.airdates().get(&Episode::new(season, number))?;
            if (day - today).whole_days() <= 1 {
                return None;
            }
            first = Some(first.map_or(day, |earliest: Date| earliest.min(day)));
        }
        first
    }
}

/// An explicit TV marker is enough; a bare query needs exact matching episode evidence.
pub fn lookup_show(query: &str, releases: &[Release]) -> Option<String> {
    if let Some(show) = query_show(query) {
        return Some(show);
    }
    let tokens = title_tokens(query);
    if !tokens.is_empty()
        && releases.iter().any(|release| {
            release_episodes(&release.title).is_some_and(|(series, _, _)| series == tokens)
        })
    {
        Some(query.split_whitespace().collect::<Vec<_>>().join(" "))
    } else {
        None
    }
}
