//! Persistent disk cache for TVmaze show schedules under `XDG_STATE_HOME`.
//!
//! Entries expire after [`SCHEDULE_CACHE_TTL`] (18 hours). Only confirmed
//! TVmaze responses (`Some(schedule)` or `None` for no unique match) are
//! cached; transient transport, HTTP, and rate-limit errors are never cached.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Episode, ShowSchedule};
use crate::config::tvmaze_base_url;
use crate::datetime::parse_date;
use crate::models::nonnegative_int;
use crate::titles::title_tokens;

/// Default schedule cache TTL: 18 hours (within the 12–24h target window).
pub const SCHEDULE_CACHE_TTL: Duration = Duration::from_secs(18 * 3600);

const CACHE_VERSION: u32 = 1;
const MAX_ENTRIES: usize = 500;
const MAX_CACHE_BYTES: u64 = 8 * 1024 * 1024;
const FUTURE_SKEW_SECS: i64 = 300;

#[derive(Debug, Default, Serialize, Deserialize)]
struct DiskCache {
    version: u32,
    entries: BTreeMap<String, CachedEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedEntry {
    fetched_at: i64,
    schedule: Option<CachedSchedule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedSchedule {
    name: String,
    status: Option<String>,
    /// `(season, episode, YYYY-MM-DD)`
    airdates: Vec<(String, String, String)>,
    /// Undated known regular episodes `(season, episode)`.
    #[serde(default)]
    undated: Vec<(String, String)>,
}

impl CachedSchedule {
    fn from_schedule(schedule: &ShowSchedule) -> Self {
        let airdates = schedule
            .airdates()
            .iter()
            .map(|(Episode(s, e), day)| (s.to_string(), e.to_string(), day.to_string()))
            .collect();
        let undated = schedule
            .known_episodes()
            .iter()
            .filter(|ep| !schedule.airdates().contains_key(*ep))
            .map(|Episode(s, e)| (s.to_string(), e.to_string()))
            .collect();
        Self {
            name: schedule.name().to_owned(),
            status: schedule.status().map(str::to_owned),
            airdates,
            undated,
        }
    }

    fn into_schedule(self) -> Option<ShowSchedule> {
        let mut airdates = BTreeMap::new();
        for (season, number, date) in self.airdates {
            let season = nonnegative_int(&season).ok()?;
            let number = nonnegative_int(&number).ok()?;
            let day = parse_date(&date)?;
            airdates.insert(Episode(season, number), day);
        }
        let mut undated = BTreeSet::new();
        for (season, number) in self.undated {
            let season = nonnegative_int(&season).ok()?;
            let number = nonnegative_int(&number).ok()?;
            undated.insert(Episode(season, number));
        }
        Some(ShowSchedule::new(self.name, airdates, self.status, undated))
    }
}

/// On-disk cache of TVmaze show schedules.
#[derive(Debug, Default)]
pub struct ScheduleCache {
    entries: BTreeMap<String, CachedEntry>,
}

impl ScheduleCache {
    fn cache_key(base_url: &str, unique: bool, show: &str) -> Option<String> {
        let tokens = title_tokens(show);
        if tokens.is_empty() {
            return None;
        }
        let normalized_url = tvmaze_base_url(base_url)
            .map(|u| u.to_string())
            .unwrap_or_else(|_| base_url.to_owned());
        let mode = if unique { "u" } else { "s" };
        Some(format!("{normalized_url}|{mode}|{}", tokens.join(" ")))
    }

    fn is_fresh(fetched_at: i64, now: DateTime<Utc>, ttl: Duration) -> bool {
        let now_ts = now.timestamp();
        let ttl_secs = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
        fetched_at <= now_ts.saturating_add(FUTURE_SKEW_SECS)
            && now_ts.saturating_sub(fetched_at) <= ttl_secs
    }

    /// Load fresh entries from `path`. Missing, oversized, or malformed cache
    /// files are ignored so schedule checks fall back cleanly to TVmaze.
    pub fn load(path: &Path, now: DateTime<Utc>, ttl: Duration) -> Self {
        let Ok(meta) = fs::metadata(path) else {
            return Self::default();
        };
        if !meta.is_file() || meta.len() > MAX_CACHE_BYTES {
            return Self::default();
        }
        let Ok(data) = fs::read(path) else {
            return Self::default();
        };
        let Ok(disk) = serde_json::from_slice::<DiskCache>(&data) else {
            return Self::default();
        };
        if disk.version != CACHE_VERSION {
            return Self::default();
        }
        let mut entries = disk.entries;
        entries.retain(|_, entry| Self::is_fresh(entry.fetched_at, now, ttl));
        Self { entries }
    }

    /// Look up a fresh cached result. Returns `None` on cache miss or expiry,
    /// `Some(None)` on a cached no-unique-match, and `Some(Some(schedule))` on
    /// a cached schedule.
    pub fn get(
        &self,
        base_url: &str,
        unique: bool,
        show: &str,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> Option<Option<ShowSchedule>> {
        let key = Self::cache_key(base_url, unique, show)?;
        let entry = self.entries.get(&key)?;
        if !Self::is_fresh(entry.fetched_at, now, ttl) {
            return None;
        }
        match &entry.schedule {
            None => Some(None),
            Some(cached) => cached.clone().into_schedule().map(Some),
        }
    }

    /// Insert or refresh a confirmed TVmaze outcome and evict the oldest
    /// entries beyond [`MAX_ENTRIES`].
    pub fn insert(
        &mut self,
        base_url: &str,
        unique: bool,
        show: &str,
        schedule: Option<&ShowSchedule>,
        now: DateTime<Utc>,
    ) {
        let Some(key) = Self::cache_key(base_url, unique, show) else {
            return;
        };
        self.entries.insert(
            key,
            CachedEntry {
                fetched_at: now.timestamp(),
                schedule: schedule.map(CachedSchedule::from_schedule),
            },
        );
        while self.entries.len() > MAX_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Atomically write the cache file with owner-only permissions, evicting
    /// the oldest entries if needed so the file stays within `MAX_CACHE_BYTES`.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        self.save_with_limit(path, MAX_CACHE_BYTES)
    }

    fn save_with_limit(&self, path: &Path, max_bytes: u64) -> io::Result<()> {
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let bytes = encode_bounded(&self.entries, max_bytes)?;
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir)?;
        let mut file = tempfile::Builder::new()
            .prefix(".tvmaze-cache-")
            .tempfile_in(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

fn serialize_entries(entries: &BTreeMap<String, CachedEntry>) -> io::Result<Vec<u8>> {
    let mut buf = serde_json::to_vec(&DiskCache {
        version: CACHE_VERSION,
        entries: entries.clone(),
    })?;
    buf.push(b'\n');
    Ok(buf)
}

/// Encode `entries` within `max_bytes`, dropping the oldest entries first so
/// the written file never exceeds `load`'s byte limit.
fn encode_bounded(entries: &BTreeMap<String, CachedEntry>, max_bytes: u64) -> io::Result<Vec<u8>> {
    let full = serialize_entries(entries)?;
    if (full.len() as u64) <= max_bytes || entries.is_empty() {
        return Ok(full);
    }
    let mut newest: Vec<(&String, i64)> = entries.iter().map(|(k, v)| (k, v.fetched_at)).collect();
    newest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let subset = |keep: usize| -> BTreeMap<String, CachedEntry> {
        newest[..keep]
            .iter()
            .filter_map(|(k, _)| entries.get(*k).map(|v| ((*k).clone(), v.clone())))
            .collect()
    };

    let (mut lo, mut hi) = (0usize, newest.len());
    let mut best = serialize_entries(&BTreeMap::new())?;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let encoded = serialize_entries(&subset(mid))?;
        if (encoded.len() as u64) <= max_bytes {
            best = encoded;
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn schedule_cache_round_trips_wide_coordinates_negative_hits_and_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/find-torrent/tvmaze-cache.json");
        let now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let ttl = Duration::from_secs(12 * 3600);
        let url = "https://api.tvmaze.com";

        let mut airdates = BTreeMap::new();
        airdates.insert(
            Episode::new(1, 1),
            NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
        );
        airdates.insert(
            Episode(1u64.into(), 9_999_999_999u64.into()),
            NaiveDate::from_ymd_opt(2026, 10, 20).unwrap(),
        );
        let mut undated = BTreeSet::new();
        undated.insert(Episode::new(2, 1));
        let schedule = ShowSchedule::new("Severance", airdates, Some("Running".into()), undated);

        let mut cache = ScheduleCache::default();
        cache.insert(url, true, "Severance", Some(&schedule), now);
        cache.insert(url, true, "Remake", None, now);
        cache.save(&path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(
                path.parent()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }

        let loaded = ScheduleCache::load(&path, now + chrono::Duration::hours(6), ttl);
        let hit = loaded
            .get(
                url,
                true,
                "severance",
                now + chrono::Duration::hours(6),
                ttl,
            )
            .expect("fresh hit")
            .expect("schedule present");
        assert_eq!(hit.name(), "Severance");
        assert_eq!(hit.status(), Some("Running"));
        assert_eq!(hit.airdates().len(), 2);
        assert!(hit.known_episodes().contains(&Episode::new(2, 1)));
        assert!(
            hit.airdates()
                .contains_key(&Episode(1u64.into(), 9_999_999_999u64.into()))
        );

        let negative = loaded
            .get(url, true, "Remake", now + chrono::Duration::hours(6), ttl)
            .expect("negative cache hit");
        assert!(negative.is_none());

        // Expired after TTL.
        let expired_time = now + chrono::Duration::hours(13);
        let expired = ScheduleCache::load(&path, expired_time, ttl);
        assert!(
            expired
                .get(url, true, "Severance", expired_time, ttl)
                .is_none()
        );

        // Corrupt file falls back cleanly to empty cache.
        fs::write(&path, b"{not json").unwrap();
        let corrupt = ScheduleCache::load(&path, now, ttl);
        assert!(corrupt.get(url, true, "Severance", now, ttl).is_none());
    }

    #[test]
    fn save_evicts_oldest_entries_to_fit_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tvmaze-cache.json");
        let base = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
        let ttl = Duration::from_secs(12 * 3600);
        let url = "https://api.tvmaze.com";

        let mut cache = ScheduleCache::default();
        for i in 0..5u32 {
            let mut airdates = BTreeMap::new();
            for ep in 1..=10u32 {
                airdates.insert(
                    Episode::new(1, ep),
                    NaiveDate::from_ymd_opt(2026, 10, ep).unwrap(),
                );
            }
            let name = format!("Show{i}");
            let sched = ShowSchedule::new(&name, airdates, Some("Running".into()), BTreeSet::new());
            cache.insert(
                url,
                true,
                &name,
                Some(&sched),
                base + chrono::Duration::seconds(i64::from(i)),
            );
        }
        let full_len = serialize_entries(&cache.entries).unwrap().len() as u64;
        let budget = full_len / 2;
        cache.save_with_limit(&path, budget).unwrap();

        let written_len = fs::metadata(&path).unwrap().len();
        assert!(written_len <= budget, "{written_len} > {budget}");

        let loaded = ScheduleCache::load(&path, base + chrono::Duration::seconds(10), ttl);
        // Newest entry survived; oldest entry was evicted to fit the budget.
        assert!(
            loaded
                .get(
                    url,
                    true,
                    "Show4",
                    base + chrono::Duration::seconds(10),
                    ttl
                )
                .is_some()
        );
        assert!(
            loaded
                .get(
                    url,
                    true,
                    "Show0",
                    base + chrono::Duration::seconds(10),
                    ttl
                )
                .is_none()
        );
    }
}
