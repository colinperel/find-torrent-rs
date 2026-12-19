//! One search, in two stages so the caller can display discovery progress
//! before any per-indexer requests start. Dropping discovery cancels its I/O.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::client::{
    MergedSearch, ProwlarrClient, SearchAnswers, SearchRequest, TargetError, search_each,
    search_targets,
};
use crate::models::{IndexerRef, ParsedRows};

/// A resolved search binds its request and network pool to exactly the
/// targets that were discovered. Consume it once, streaming or collecting.
pub(crate) struct SearchSession<'a> {
    client: &'a ProwlarrClient,
    request: SearchRequest,
    targets: ParsedRows<IndexerRef>,
}

impl<'a> SearchSession<'a> {
    pub(crate) async fn discover(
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
        })
    }

    pub(crate) fn skipped_indexers(&self) -> usize {
        self.targets.skipped
    }

    pub(crate) fn stream(
        self,
        cancel: &CancellationToken,
    ) -> (ParsedRows<IndexerRef>, SearchAnswers) {
        let answers = search_each(self.client, &self.targets.rows, &self.request, cancel);
        (self.targets, answers)
    }

    pub(crate) async fn collect(self) -> Result<(ParsedRows<IndexerRef>, MergedSearch), String> {
        let (targets, answers) = self.stream(&CancellationToken::new());
        let merged = answers.merge(&targets.rows).await?;
        Ok((targets, merged))
    }
}
