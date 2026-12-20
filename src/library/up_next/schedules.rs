//! Library-wide TVmaze checks. A run visits one show at a time, reporting
//! progress without touching live rows. Only confirmed answers reach disk.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use time::{Date, UtcDateTime};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::{UpNextShow, cache::CacheFile};
use crate::airdates::{AirdatesError, ShowSchedule, TvmazeClient};
use crate::library::LibraryScan;

#[cfg(test)]
mod tests;

/// Fallback when a 429 has no usable Retry-After hint.
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(3),
    Duration::from_secs(6),
    Duration::from_secs(10),
];

pub(crate) enum Progress {
    Checked {
        row: usize,
        result: Result<Option<ShowSchedule>, AirdatesError>,
    },
    Waiting {
        attempt: usize,
        max: usize,
        wait: Duration,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Completion {
    Complete,
    RateLimited,
    Cancelled,
}

/// One session's optional cache and dedicated TVmaze connection pool. Construct
/// the client on the first explicit check, never on the foreground thread.
pub(crate) struct Schedules {
    url: String,
    client: OnceCell<TvmazeClient>,
    file: Option<CacheFile>,
}

impl Schedules {
    pub(crate) fn new(url: String, path: Option<PathBuf>) -> Self {
        Self {
            url,
            client: OnceCell::new(),
            file: path.map(CacheFile::new),
        }
    }

    /// No cache configured means no background load or wait before checking.
    pub(crate) fn hydrate(
        &self,
        library: Arc<LibraryScan>,
        today: Date,
    ) -> Option<impl Future<Output = BTreeMap<Vec<String>, (String, UpNextShow)>> + use<>> {
        let file = self.file.clone()?;
        let url = self.url.clone();
        Some(async move { file.hydrate(library, today, url).await })
    }

    async fn lookup(
        &self,
        name: &str,
        report: impl Fn(Progress),
    ) -> Result<Option<ShowSchedule>, AirdatesError> {
        let client = self
            .client
            .get_or_try_init(|| async { TvmazeClient::new(&self.url) })
            .await?;
        let mut backoff = BACKOFF.into_iter().enumerate();
        loop {
            match client.fetch(name, true).await {
                Ok(schedule) => return Ok(schedule),
                Err((AirdatesError::RateLimited, hint)) => {
                    let Some((attempt, fallback)) = backoff.next() else {
                        return Err(AirdatesError::RateLimited);
                    };
                    let wait = hint.unwrap_or(fallback);
                    report(Progress::Waiting {
                        attempt: attempt + 1,
                        max: BACKOFF.len(),
                        wait,
                    });
                    tokio::time::sleep(wait).await;
                }
                Err((error, _)) => return Err(error),
            }
        }
    }

    pub(crate) async fn check(
        &self,
        rows: Vec<(usize, String)>,
        cancel: CancellationToken,
        report: impl Fn(usize, Progress),
    ) -> Completion {
        let mut cache = match &self.file {
            Some(file) => tokio::select! {
                biased;
                () = cancel.cancelled() => return Completion::Cancelled,
                loaded = file.load() => loaded,
            },
            None => None,
        };
        let mut dirty = false;
        let mut completion = Completion::Complete;
        for (i, (row, name)) in rows.into_iter().enumerate() {
            let send = |progress| report(i + 1, progress);
            // Dropping the lookup interrupts either a request or a retry wait.
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                result = self.lookup(&name, send) => result,
            };
            if matches!(result, Err(AirdatesError::RateLimited)) {
                completion = Completion::RateLimited;
                break;
            }
            if let Ok(schedule) = &result
                && let Some(cache) = cache.as_mut()
            {
                cache.insert(
                    &self.url,
                    true,
                    &name,
                    schedule.as_ref(),
                    UtcDateTime::now(),
                );
                dirty = true;
            }
            send(Progress::Checked { row, result });
        }
        // Keep completed work even on cancellation or exhausted retries. A
        // timed-out read leaves no cache to save over an unread file.
        if dirty && let (Some(file), Some(cache)) = (&self.file, cache) {
            file.save(cache).await;
        }
        if cancel.is_cancelled() {
            Completion::Cancelled
        } else {
            completion
        }
    }
}
