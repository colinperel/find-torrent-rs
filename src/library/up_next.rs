//! One library show's Up Next standing: eligibility, schedule lookup result,
//! and the ready episodes submitted for grab this session.

mod cache;
pub(crate) mod schedules;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Unbounded};

use time::Date;

use super::{
    EpisodeProgress, ReleaseCoverage, Series, UpNextSearchPlan, episode_progress,
    up_next_search_plan,
};
use crate::airdates::{Episode, ShowSchedule};

/// Why a library series cannot be checked against a schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ineligible {
    /// Duplicate folders for one title, or an unreadable folder.
    IncompleteScan,
    /// No regular episodes were indexed.
    NoEpisodes,
}

/// Where a show stands, independent of how it is displayed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpNextStanding {
    /// Aired episodes after the owned frontier remain unsubmitted.
    Ready,
    /// Every ready episode was submitted this session.
    Submitted,
    /// Running, with nothing aired after the owned frontier.
    CaughtUp(CaughtUp),
    /// The schedule reports a status other than running.
    Ended,
    /// Eligible, but no schedule lookup has answered yet.
    NotChecked,
    /// Needs attention before Up Next can say anything.
    Issue(Issue),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaughtUp {
    /// Only gaps before the owned frontier are missing.
    OlderGaps,
    /// The next episode has an announced air date.
    NextAnnounced,
    NoDateAnnounced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Issue {
    Ineligible(Ineligible),
    /// The last schedule lookup failed.
    LookupFailed,
    /// No unique schedule matched the series.
    Unmatched,
    /// The schedule carries no running status.
    StatusUnknown,
    /// Running, but some known episodes lack air dates.
    DatesIncomplete,
}

/// Up Next's groups in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UpNextGroup {
    Ready,
    Submitted,
    CaughtUp,
    Ended,
    NotChecked,
    Issue,
}

impl UpNextStanding {
    pub fn group(self) -> UpNextGroup {
        match self {
            Self::Ready => UpNextGroup::Ready,
            Self::Submitted => UpNextGroup::Submitted,
            Self::CaughtUp(_) => UpNextGroup::CaughtUp,
            Self::Ended => UpNextGroup::Ended,
            Self::NotChecked => UpNextGroup::NotChecked,
            Self::Issue(_) => UpNextGroup::Issue,
        }
    }
}

/// Successful grabs outlive individual library snapshots and schedule answers.
#[derive(Default)]
pub struct Submissions(BTreeMap<Vec<String>, SeriesSubmissions>);

#[derive(Default)]
struct SeriesSubmissions {
    episodes: BTreeSet<Episode>,
    /// Resolve once, against the first available schedule and the POST date.
    pending_packs: Vec<(ReleaseCoverage, Date)>,
}

impl Submissions {
    pub fn record(&mut self, coverages: impl IntoIterator<Item = (ReleaseCoverage, Date)>) {
        for (coverage, day) in coverages {
            let series = self.0.entry(coverage.tokens().to_vec()).or_default();
            match coverage {
                ReleaseCoverage::Episodes { episodes, .. } => series.episodes.extend(episodes),
                ReleaseCoverage::Seasons { .. } => series.pending_packs.push((coverage, day)),
            }
        }
    }
}

#[derive(Debug)]
enum Lookup {
    NotChecked,
    Failed,
    Unmatched,
    Matched {
        schedule: ShowSchedule,
        progress: EpisodeProgress,
        submitted: BTreeSet<Episode>,
    },
}

/// One library show's Up Next state for a session.
#[derive(Debug)]
pub struct UpNextShow {
    ineligible: Option<Ineligible>,
    /// Owned frontier of the library snapshot used for the current progress.
    frontier: Option<Episode>,
    lookup: Lookup,
}

impl UpNextShow {
    pub fn new(series: &Series) -> Self {
        let ineligible = if series.is_incomplete() {
            Some(Ineligible::IncompleteScan)
        } else if series.episodes().is_empty() {
            Some(Ineligible::NoEpisodes)
        } else {
            None
        };
        Self {
            ineligible,
            frontier: None,
            lookup: Lookup::NotChecked,
        }
    }

    /// True when the series can be checked against a schedule.
    pub fn is_eligible(&self) -> bool {
        self.ineligible.is_none()
    }

    /// Record a schedule lookup answer against the `owned` regular episodes;
    /// `None` means no unique match. Submissions still ready survive.
    pub fn record_schedule(
        &mut self,
        schedule: Option<ShowSchedule>,
        owned: &BTreeSet<Episode>,
        today: Date,
    ) {
        let previous = std::mem::replace(&mut self.lookup, Lookup::Unmatched);
        let Some(schedule) = schedule else {
            return;
        };
        self.frontier = owned.last().cloned();
        let progress = episode_progress(&schedule, owned, today);
        let mut submitted = match previous {
            Lookup::Matched { submitted, .. } => submitted,
            _ => BTreeSet::new(),
        };
        submitted.retain(|ep| progress.ready_episodes.contains(ep));
        self.lookup = Lookup::Matched {
            schedule,
            progress,
            submitted,
        };
    }

    /// Record a failed lookup, dropping the previous schedule and its ready set.
    pub fn record_failure(&mut self) {
        self.lookup = Lookup::Failed;
    }

    pub fn schedule(&self) -> Option<&ShowSchedule> {
        match &self.lookup {
            Lookup::Matched { schedule, .. } => Some(schedule),
            _ => None,
        }
    }

    pub fn progress(&self) -> Option<&EpisodeProgress> {
        match &self.lookup {
            Lookup::Matched { progress, .. } => Some(progress),
            _ => None,
        }
    }

    /// Ready episodes submitted for grab this session, sorted.
    pub fn submitted(&self) -> Vec<Episode> {
        match &self.lookup {
            Lookup::Matched { submitted, .. } => submitted.iter().cloned().collect(),
            _ => Vec::new(),
        }
    }

    fn ready_and_submitted(&self) -> Option<(&[Episode], &BTreeSet<Episode>)> {
        match &self.lookup {
            Lookup::Matched {
                progress,
                submitted,
                ..
            } => Some((&progress.ready_episodes, submitted)),
            _ => None,
        }
    }

    /// Aired-since-owned episodes not yet submitted this session.
    pub fn outstanding(&self) -> Vec<Episode> {
        self.ready_and_submitted()
            .map(|(ready, submitted)| {
                ready
                    .iter()
                    .filter(|ep| !submitted.contains(ep))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The first outstanding episode.
    pub fn target(&self) -> Option<&Episode> {
        let (ready, submitted) = self.ready_and_submitted()?;
        ready.iter().find(|ep| !submitted.contains(ep))
    }

    /// Search strategy for the outstanding episodes.
    pub fn search_plan(&self) -> Option<UpNextSearchPlan> {
        up_next_search_plan(&self.outstanding())
    }

    /// Project this session's submissions onto the currently ready episodes.
    /// True when any episode was newly submitted for this schedule.
    pub fn apply_submissions(&mut self, tokens: &[String], session: &mut Submissions) -> bool {
        let Some(series) = session.0.get_mut(tokens) else {
            return false;
        };
        let Lookup::Matched {
            schedule,
            progress,
            submitted,
        } = &mut self.lookup
        else {
            return false;
        };
        // The row may predate the POST or have been loaded days later. Resolve
        // packs at claim time, then project onto the row's own day below.
        for (pack, cutoff) in series.pending_packs.drain(..) {
            if let Some(frontier) = &self.frontier
                && schedule.status() == Some("Running")
            {
                let coverage = schedule.episode_coverage(cutoff);
                let ready = coverage.aired.range((Excluded(frontier), Unbounded));
                series
                    .episodes
                    .extend(ready.filter(|ep| pack.covers(ep)).cloned());
            }
        }
        let before = submitted.len();
        submitted.extend(
            progress
                .ready_episodes
                .iter()
                .filter(|ep| series.episodes.contains(ep))
                .cloned(),
        );
        submitted.len() != before
    }

    pub fn standing(&self) -> UpNextStanding {
        if let Some(reason) = self.ineligible {
            return UpNextStanding::Issue(Issue::Ineligible(reason));
        }
        let (schedule, progress, submitted) = match &self.lookup {
            Lookup::NotChecked => return UpNextStanding::NotChecked,
            Lookup::Failed => return UpNextStanding::Issue(Issue::LookupFailed),
            Lookup::Unmatched => return UpNextStanding::Issue(Issue::Unmatched),
            Lookup::Matched {
                schedule,
                progress,
                submitted,
            } => (schedule, progress, submitted),
        };
        if self.target().is_some() {
            UpNextStanding::Ready
        } else if !submitted.is_empty() {
            UpNextStanding::Submitted
        } else if schedule.status() != Some("Running") {
            if schedule.status().is_some() {
                UpNextStanding::Ended
            } else {
                UpNextStanding::Issue(Issue::StatusUnknown)
            }
        } else if progress.dates_incomplete {
            UpNextStanding::Issue(Issue::DatesIncomplete)
        } else if !progress.backlog.is_empty() {
            UpNextStanding::CaughtUp(CaughtUp::OlderGaps)
        } else if progress.future().is_some() {
            UpNextStanding::CaughtUp(CaughtUp::NextAnnounced)
        } else {
            UpNextStanding::CaughtUp(CaughtUp::NoDateAnnounced)
        }
    }
}

#[cfg(test)]
#[path = "up_next/tests.rs"]
mod tests;
