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
    use crate::client::{IndexerAnswer, ProviderError};
    use crate::results::{Filters, Overlays, filter_listings};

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

    fn permutations(n: usize) -> Vec<Vec<usize>> {
        if n == 0 {
            return vec![vec![]];
        }
        let mut all = Vec::new();
        for shorter in permutations(n - 1) {
            for at in 0..=shorter.len() {
                let mut order = shorter.clone();
                order.insert(at, n - 1);
                all.push(order);
            }
        }
        all
    }

    fn target(id: u64, name: &str) -> IndexerRef {
        IndexerRef {
            indexer_id: id.into(),
            name: name.into(),
            enabled: true,
        }
    }

    fn listing(title: &str, id: u64, guid: &str, hash: Option<&str>) -> Release {
        Release::from_payload(&serde_json::json!({
            "title": title, "protocol": "torrent", "seeders": 20,
            "indexerId": id, "guid": guid, "infoHash": hash,
        }))
        .unwrap()
    }

    fn answer(indexer: &IndexerRef, releases: Vec<Release>, skipped: usize) -> IndexerAnswer {
        IndexerAnswer {
            indexer: indexer.clone(),
            releases,
            error: None,
            skipped,
        }
    }

    fn failed(indexer: &IndexerRef) -> IndexerAnswer {
        IndexerAnswer {
            error: Some(ProviderError::invalid_data(format!(
                "{} failed",
                indexer.name
            ))),
            ..answer(indexer, Vec::new(), 0)
        }
    }

    /// Everything a frontend reads from a partial or complete merge.
    fn observe(merged: &MergedSearch) -> (Vec<String>, Vec<(String, String)>, usize, bool) {
        (
            merged.releases().map(|r| r.title.clone()).collect(),
            merged
                .failures()
                .map(|f| (f.indexer.name, f.error.to_string()))
                .collect(),
            merged.skipped_releases(),
            merged.complete(),
        )
    }

    /// Grab targets of the displayed rows, in display order.
    fn shown(merged: &MergedSearch, filters: &Filters) -> Vec<(u64, String)> {
        let releases: Vec<_> = merged.releases().collect();
        filter_listings(&releases, filters, Overlays::default())
            .kept
            .iter()
            .map(|&i| {
                let (id, guid) = releases[i].grab_target().unwrap();
                (id.to_string().parse().unwrap(), guid.to_owned())
            })
            .collect()
    }

    #[test]
    fn arrival_order_never_changes_a_merge_but_target_order_does() {
        let hash = "ab".repeat(20);
        let targets: Vec<_> = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"]
            .into_iter()
            .zip(1..)
            .map(|(name, id)| target(id, name))
            .collect();
        // Alpha and Charlie carry one content under two grab targets with
        // equal rank, so only position decides which mirror represents it.
        let answers = [
            answer(
                &targets[0],
                vec![listing("Film.2020.1080p.WEB", 1, "a", Some(&hash))],
                0,
            ),
            failed(&targets[1]),
            answer(
                &targets[2],
                vec![
                    listing("Film.2020.1080p.WEB", 3, "c", Some(&hash.to_uppercase())),
                    listing("Film.2020.2160p.WEB", 3, "c4k", None),
                ],
                1,
            ),
            answer(&targets[3], Vec::new(), 2),
            failed(&targets[4]),
        ];
        let in_target_order = |arrived: &[usize]| {
            let mut sorted = arrived.to_vec();
            sorted.sort_unstable();
            let mut merged = MergedSearch::new(targets.clone());
            for i in sorted {
                merged.add(answers[i].clone());
            }
            merged
        };
        let quality = Filters {
            protocol_filter: crate::models::ProtocolFilter::Any,
            ..Filters::default()
        };
        let prowlarr = Filters {
            sort_order: crate::models::SortOrder::Prowlarr,
            ..quality.clone()
        };
        let orders = permutations(answers.len());
        assert_eq!(orders.len(), 120);
        for order in &orders {
            let mut merged = MergedSearch::new(targets.clone());
            for (n, &i) in order.iter().enumerate() {
                let at = merged.add(answers[i].clone());
                assert_eq!(merged.answers[at].indexer, targets[i], "{order:?}");
                // Each partial snapshot matches the same answers merged in target order.
                let expected = in_target_order(&order[..=n]);
                assert_eq!(observe(&merged), observe(&expected), "{order:?}");
                assert_eq!(shown(&merged, &quality), shown(&expected, &quality));
            }
            assert_eq!(
                observe(&merged),
                (
                    vec![
                        "Film.2020.1080p.WEB".into(),
                        "Film.2020.1080p.WEB".into(),
                        "Film.2020.2160p.WEB".into(),
                    ],
                    vec![
                        ("Bravo".into(), "Bravo failed".into()),
                        ("Echo".into(), "Echo failed".into()),
                    ],
                    3,
                    true,
                ),
                "{order:?}"
            );
            let issues = SearchIssues::from_answers(&merged, 0);
            assert!(issues.incomplete() && merged.all_failed().is_none());
            // The first target's mirror represents the shared content.
            assert_eq!(
                shown(&merged, &quality),
                [(3, "c4k".into()), (1, "a".into())],
                "{order:?}"
            );
            assert_eq!(
                shown(&merged, &prowlarr),
                [(1, "a".into()), (3, "c4k".into())],
                "{order:?}"
            );
        }

        // Intentional: discovery order breaks ties between equal-rank mirrors.
        let reversed: Vec<_> = targets.iter().rev().cloned().collect();
        let mut merged = MergedSearch::new(reversed);
        for answer in &answers {
            merged.add(answer.clone());
        }
        assert_eq!(
            observe(&merged).1,
            [
                ("Echo".into(), "Echo failed".into()),
                ("Bravo".into(), "Bravo failed".into()),
            ]
        );
        assert_eq!(
            shown(&merged, &quality),
            [(3, "c4k".into()), (3, "c".into())]
        );
        assert_eq!(
            shown(&merged, &prowlarr),
            [(3, "c".into()), (3, "c4k".into())]
        );
    }

    #[test]
    fn every_arrival_order_reports_total_failure_in_target_order() {
        let targets = [target(1, "Alpha"), target(2, "Bravo"), target(3, "Charlie")];
        for order in permutations(targets.len()) {
            let mut merged = MergedSearch::new(targets.to_vec());
            for (n, &i) in order.iter().enumerate() {
                assert!(merged.all_failed().is_none(), "{order:?} after {n}");
                merged.add(failed(&targets[i]));
            }
            let error = merged.all_failed().unwrap();
            assert_eq!(
                error.to_string(),
                "every indexer search failed: Alpha: Alpha failed; \
                 Bravo: Bravo failed; Charlie: Charlie failed",
                "{order:?}"
            );
        }
    }
}
