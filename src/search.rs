//! One search, in two stages so the caller can display discovery progress
//! before any per-indexer requests start. Dropping discovery cancels its I/O.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::airdates::{AirdatesError, ShowSchedule, lookup_show};
use crate::client::{
    AllFailed, IndexerFailure, MergedSearch, ProwlarrClient, SearchAnswers, SearchRequest,
    TargetError, search_each, search_targets,
};
use crate::models::{IndexerRef, ParsedRows, Release};

/// State of the optional TVmaze check. A disabled or inapplicable lookup
/// is not a failure; nor is a completed lookup without a matching show.
#[derive(Clone, Debug, Default)]
pub enum ScheduleStatus {
    #[default]
    NotRequested,
    Pending,
    NoMatch,
    Available(ShowSchedule),
    Failed(AirdatesError),
}

impl From<Result<Option<ShowSchedule>, AirdatesError>> for ScheduleStatus {
    fn from(result: Result<Option<ShowSchedule>, AirdatesError>) -> Self {
        match result {
            Ok(Some(schedule)) => Self::Available(schedule),
            Ok(None) => Self::NoMatch,
            Err(error) => Self::Failed(error),
        }
    }
}

impl ScheduleStatus {
    pub fn available(&self) -> Option<&ShowSchedule> {
        match self {
            Self::Available(schedule) => Some(schedule),
            _ => None,
        }
    }

    pub fn failure(&self) -> Option<&AirdatesError> {
        match self {
            Self::Failed(error) => Some(error),
            _ => None,
        }
    }
}

/// Evidence for one search, shared by collected results and streamed snapshots.
#[derive(Clone, Default)]
pub struct SearchStatus {
    pub indexers: SearchIssues,
    pub schedule: ScheduleStatus,
}

impl SearchStatus {
    /// A requested check that hasn't succeeded yet is not safe for unattended selection.
    pub fn incomplete(&self) -> bool {
        self.indexers.incomplete()
            || matches!(
                self.schedule,
                ScheduleStatus::Pending | ScheduleStatus::Failed(_)
            )
    }
}

/// Overlap an explicit show's schedule with a collected search. Only consider
/// a bare query after matching episode evidence. A fatal search error drops
/// any pending lookup immediately; a schedule failure leaves usable rows.
pub async fn search_with_enrichment<E, F>(
    query: &str,
    search: impl Future<Output = Result<CollectedSearch, E>>,
    fetch: Option<impl FnOnce(String) -> F>,
) -> Result<CollectedSearch, E>
where
    F: Future<Output = Result<Option<ShowSchedule>, AirdatesError>>,
{
    let Some(fetch) = fetch else {
        return search.await;
    };
    if let Some(name) = lookup_show(query, &[]) {
        let (mut found, schedule) = tokio::try_join!(search, async { Ok(fetch(name).await) })?;
        found.status.schedule = schedule.into();
        return Ok(found);
    }
    let mut found = search.await?;
    if let Some(name) = lookup_show(query, &found.releases) {
        found.status.schedule = fetch(name).await.into();
    }
    Ok(found)
}

/// Missing provider evidence that can change the result order. This snapshot is
/// independent of whether answers are streamed or collected for display.
#[derive(Clone, Default)]
pub struct SearchIssues {
    pub failures: Arc<[IndexerFailure]>,
    pub skipped_indexers: usize,
    pub skipped_releases: usize,
}

impl SearchIssues {
    pub fn from_answers(merged: &MergedSearch, skipped_indexers: usize) -> Self {
        Self {
            failures: merged.failures().collect(),
            skipped_indexers,
            skipped_releases: merged.skipped_releases(),
        }
    }

    pub fn incomplete(&self) -> bool {
        !self.failures.is_empty() || self.skipped_indexers != 0 || self.skipped_releases != 0
    }
}

/// All usable releases in target order, with any partial failures.
pub struct CollectedSearch {
    pub releases: Vec<Release>,
    pub matched_indexers: Option<Vec<IndexerRef>>,
    pub status: SearchStatus,
}

/// A resolved search binds its request and network pool to exactly the
/// targets that were discovered. Consume it once, streaming or collecting.
pub struct SearchSession<'a> {
    client: &'a ProwlarrClient,
    request: SearchRequest,
    targets: ParsedRows<IndexerRef>,
    filtered: bool,
}

impl<'a> SearchSession<'a> {
    /// Resolve enabled targets before starting any search requests.
    /// The timeout applies to discovery, not the per-indexer read budget.
    pub async fn discover(
        client: &'a ProwlarrClient,
        needle: Option<&str>,
        request: SearchRequest,
        timeout: Option<Duration>,
    ) -> Result<Self, TargetError> {
        let targets = search_targets(client, needle, timeout).await?;
        Ok(Self {
            client,
            request,
            targets,
            filtered: needle.is_some(),
        })
    }

    pub fn skipped_indexers(&self) -> usize {
        self.targets.skipped
    }

    /// Return the discovered targets and a bounded stream in arrival order.
    /// Dropping the stream cancels the underlying requests.
    pub fn stream(self, cancel: &CancellationToken) -> (ParsedRows<IndexerRef>, SearchAnswers) {
        let answers = search_each(self.client, &self.targets.rows, &self.request, cancel);
        (self.targets, answers)
    }

    /// Wait for all targets and concatenate successes in discovery order.
    pub async fn collect(self) -> Result<CollectedSearch, AllFailed> {
        let filtered = self.filtered;
        let (targets, answers) = self.stream(&CancellationToken::new());
        let merged = answers.merge(&targets.rows).await?;
        Ok(CollectedSearch {
            status: SearchStatus {
                indexers: SearchIssues::from_answers(&merged, targets.skipped),
                schedule: ScheduleStatus::NotRequested,
            },
            releases: merged
                .answers
                .into_iter()
                .flat_map(|a| a.releases)
                .collect(),
            matched_indexers: filtered.then_some(targets.rows),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_search_drops_pending_schedule_without_waiting() {
        let (started, ready) = tokio::sync::oneshot::channel();
        let search = async {
            ready.await.unwrap();
            Err("provider down")
        };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            search_with_enrichment(
                "Fixture S01E01",
                search,
                Some(|_| async move {
                    started.send(()).unwrap();
                    std::future::pending().await
                }),
            ),
        )
        .await
        .expect("search waited on TVmaze or lookup did not overlap search");
        assert!(matches!(result, Err("provider down")));
    }

    #[test]
    fn schedule_failures_and_provider_issues_are_independent() {
        let mut status = SearchStatus::default();
        assert!(!status.incomplete());
        status.schedule = ScheduleStatus::Pending;
        assert!(status.incomplete());
        status.schedule = Err(AirdatesError::RateLimited).into();
        assert!(status.incomplete());
        assert_eq!(status.schedule.failure(), Some(&AirdatesError::RateLimited));
        assert!(!status.indexers.incomplete());
        status.schedule = Ok(None).into();
        assert!(matches!(status.schedule, ScheduleStatus::NoMatch));
        assert!(!status.incomplete());
        status.indexers.skipped_releases = 1;
        assert!(status.incomplete());
    }
}
