//! Best-effort schedule cache operations. Filesystem calls can outlive the
//! timeout; keep the path lock on the blocking thread to bound stuck workers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use time::{Date, UtcDateTime};
use tokio::sync::Mutex;

use super::{LibraryScan, ScheduleCache, ShowRow, UpNextShow};
use crate::airdates::SCHEDULE_CACHE_TTL;

const CACHE_BUDGET: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub(super) struct CacheFile(Arc<Mutex<PathBuf>>);

impl CacheFile {
    pub(super) fn new(path: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(path)))
    }

    async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Path) -> T + Send + 'static,
    ) -> Option<T> {
        tokio::time::timeout(CACHE_BUDGET, async {
            let path = self.0.clone().lock_owned().await;
            tokio::task::spawn_blocking(move || work(&path)).await.ok()
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn load(&self) -> Option<ScheduleCache> {
        self.run(load).await
    }

    pub(super) async fn save(&self, cache: ScheduleCache) {
        self.run(move |path| cache.save(path)).await;
    }

    /// Decode schedules and derive progress off the event loop. Send only the
    /// rows with a fresh hit, including cached negative lookups.
    pub(super) async fn hydrate(
        &self,
        library: Arc<LibraryScan>,
        today: Date,
        url: String,
    ) -> BTreeMap<Vec<String>, ShowRow> {
        self.run(move |path| {
            let Some(index) = library.episodes() else {
                return BTreeMap::new();
            };
            let cache = load(path);
            let now = UtcDateTime::now();
            index
                .series()
                .iter()
                .filter_map(|(tokens, series)| {
                    let mut show = UpNextShow::new(series);
                    if !show.is_eligible() {
                        return None;
                    }
                    let result = cache.get(&url, true, series.name(), now, SCHEDULE_CACHE_TTL)?;
                    show.record_schedule(result, series.episodes(), today);
                    let mut row = ShowRow::new(series.name(), tokens, show);
                    row.lookup_complete = true;
                    Some((tokens.clone(), row))
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }
}

fn load(path: &Path) -> ScheduleCache {
    ScheduleCache::load(path, UtcDateTime::now(), SCHEDULE_CACHE_TTL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stalled_cache_operation_times_out_without_piling_up_workers() {
        let root = tempfile::tempdir().unwrap();
        let file = CacheFile::new(root.path().join("cache.json"));
        let (release, wait) = std::sync::mpsc::channel();
        let stalled = file.run(move |_| {
            let _ = wait.recv_timeout(Duration::from_secs(6));
        });
        let (first, second) = tokio::join!(biased; stalled, file.load());
        assert!(first.is_none());
        assert!(
            second.is_none(),
            "another read ran while the file was stuck"
        );
        release.send(()).unwrap();
        assert!(
            file.load().await.is_some(),
            "cache must recover on the next read"
        );
    }
}
