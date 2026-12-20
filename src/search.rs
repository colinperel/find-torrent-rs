//! One search, in two stages so the caller can display discovery progress
//! before any per-indexer requests start. Dropping discovery cancels its I/O.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::client::{
    AllFailed, IndexerFailure, ProwlarrClient, SearchAnswers, SearchRequest, TargetError,
    search_each, search_targets,
};
use crate::models::{IndexerRef, ParsedRows, Release};

/// Missing evidence that can change the result order. This snapshot is
/// independent of whether answers are streamed or collected for display.
#[derive(Clone, Default)]
pub struct SearchIssues {
    pub failures: Arc<[IndexerFailure]>,
    pub skipped_indexers: usize,
    pub skipped_releases: usize,
}

impl SearchIssues {
    pub fn incomplete(&self) -> bool {
        !self.failures.is_empty() || self.skipped_indexers != 0 || self.skipped_releases != 0
    }
}

/// All usable releases in target order, with any partial failures.
pub struct CollectedSearch {
    pub releases: Vec<Release>,
    pub matched_indexers: Option<Vec<IndexerRef>>,
    pub issues: SearchIssues,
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
            issues: SearchIssues {
                failures: merged.failures().collect(),
                skipped_indexers: targets.skipped,
                skipped_releases: merged.skipped_releases(),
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
