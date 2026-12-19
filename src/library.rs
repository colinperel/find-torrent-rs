//! Local movie and episode indexes, ownership checks, and aired-episode progress.

#[cfg(feature = "terminal")]
pub(crate) mod up_next;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use chrono::NaiveDate;
use regex::Regex;

use crate::airdates::{Episode, ShowSchedule, local_today};
use crate::formatting::{cell_len, ellipsize, grouped, terminal_text};
use crate::models::Magnitude;
use crate::titles::{
    Kind, has_episode_marker, indexed_episodes, kind_marker, pack_seasons, parsed_title,
    release_episodes, release_kind, title_tokens,
};

static MOVIE_FOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+) \((\d{4})\)$").expect("valid FileBot folder pattern"));
const VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "avi", "m4v", "mov", "ts", "wmv", "mpg", "mpeg",
];

#[derive(Debug)]
pub struct LibraryIndex {
    by_year: HashMap<String, MovieYear>,
    count: usize,
}

#[derive(Debug, Default)]
struct MovieYear {
    by_title: HashMap<Vec<String>, (usize, String)>,
    lengths: BTreeSet<usize>,
}

impl LibraryIndex {
    /// Index FileBot `Title (Year)` folders. None means the root could not be read.
    pub fn scan(root: &Path) -> Option<Self> {
        let mut index = Self {
            by_year: HashMap::new(),
            count: 0,
        };
        for (name, _) in directories(root).ok()? {
            let Some(parts) = MOVIE_FOLDER.captures(&name) else {
                continue;
            };
            let tokens = title_tokens(&parts[1]);
            if tokens.is_empty() {
                continue;
            }
            let year = index.by_year.entry(parts[2].to_owned()).or_default();
            year.lengths.insert(tokens.len());
            year.by_title.entry(tokens).or_insert((index.count, name));
            index.count += 1;
        }
        Some(index)
    }

    /// Match contiguous movie title tokens immediately followed by the folder's year.
    pub fn match_title(&self, title: &str) -> Option<&str> {
        let tokens = title_tokens(title);
        let mut best: Option<&(usize, String)> = None;
        for (end, year) in tokens.iter().enumerate() {
            if let Some(year) = self.by_year.get(year) {
                for &span in year.lengths.range(..=end) {
                    if let Some(hit) = year.by_title.get(&tokens[end - span..end])
                        && best.is_none_or(|first| hit.0 < first.0)
                    {
                        best = Some(hit);
                    }
                }
            }
        }
        best.map(|(_, name)| name.as_str())
    }
}

#[derive(Debug)]
pub struct EpisodeIndex {
    series: BTreeMap<Vec<String>, Series>,
    count: usize,
}

#[derive(Debug)]
pub struct Series {
    name: String,
    episodes: BTreeSet<Episode>,
    specials: BTreeSet<u32>,
    incomplete: bool,
}

impl Series {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Regular episodes, eligible for aired-episode progress and pack coverage.
    pub fn episodes(&self) -> &BTreeSet<Episode> {
        &self.episodes
    }

    pub fn is_incomplete(&self) -> bool {
        self.incomplete
    }
}

impl EpisodeIndex {
    /// Use the series folder for identity and files at most one subfolder deep for episode numbers.
    pub fn scan(root: &Path) -> Option<Self> {
        let mut series = BTreeMap::new();
        for (name, path) in directories(root).ok()? {
            if name.starts_with('.') {
                continue;
            }
            let tokens = title_tokens(&name);
            if tokens.is_empty() {
                continue;
            }
            let entry = series.entry(tokens);
            let duplicate = matches!(entry, std::collections::btree_map::Entry::Occupied(_));
            let record = entry.or_insert_with(|| Series {
                name,
                episodes: BTreeSet::new(),
                specials: BTreeSet::new(),
                incomplete: false,
            });
            record.incomplete |= duplicate;
            scan_episodes(&path, record, true);
        }
        let count = series
            .values()
            .map(|show| show.episodes.len() + show.specials.len())
            .sum();
        Some(Self { series, count })
    }

    pub fn series(&self) -> &BTreeMap<Vec<String>, Series> {
        &self.series
    }

    pub fn episode_count(&self) -> usize {
        self.count
    }

    /// Match only if the series is exact and every episode the release could carry is on disk.
    pub fn match_title(&self, title: &str) -> Option<String> {
        let (tokens, season, episodes) = release_episodes(title)?;
        let series = self.series.get(&tokens)?;
        if !episodes.iter().all(|&number| {
            if season == 0 {
                series.specials.contains(&number)
            } else {
                series.episodes.contains(&Episode::new(season, number))
            }
        }) {
            return None;
        }
        let first = episodes.first()?;
        let mut label = format!("{} - S{season:02}E{first:02}", series.name);
        if episodes.len() > 1 {
            let last = episodes.last()?;
            label.push_str(&format!("-E{last:02}"));
        }
        Some(label)
    }
}

fn directories(root: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut directories = Vec::new();
    for entry in root.read_dir()? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            // Keep I/O on the native path. Undecodable bytes act as token separators;
            // a UTF-8 display label can only show their replacement characters.
            directories.push((entry.file_name().to_string_lossy().into_owned(), path));
        }
    }
    // FileBot names normally use UTF-8. For Unix names containing other
    // bytes, preserve Python's surrogateescape ordering when choosing the
    // first label for two folders with the same title tokens.
    directories.sort_unstable_by(|a, b| {
        let (a, b) = (
            a.1.file_name().unwrap_or_default(),
            b.1.file_name().unwrap_or_default(),
        );
        match (a.to_str(), b.to_str()) {
            (Some(a), Some(b)) => a.cmp(b),
            _ => filename_codepoints(a).cmp(filename_codepoints(b)),
        }
    });
    Ok(directories)
}

fn filename_codepoints(name: &std::ffi::OsStr) -> impl Iterator<Item = u32> + '_ {
    name.as_encoded_bytes().utf8_chunks().flat_map(|chunk| {
        chunk
            .valid()
            .chars()
            .map(u32::from)
            .chain(chunk.invalid().iter().map(|&byte| 0xdc00 + u32::from(byte)))
    })
}

fn scan_episodes(dir: &Path, series: &mut Series, visit_subfolder: bool) {
    let Ok(entries) = dir.read_dir() else {
        series.incomplete = true;
        return;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            series.incomplete = true;
            continue;
        };
        let path = entry.path();
        // Follow links as the oracle does; never open a file or traverse deeper levels.
        let file_type = entry.file_type().and_then(|kind| {
            if kind.is_symlink() {
                path.metadata().map(|metadata| metadata.file_type())
            } else {
                Ok(kind)
            }
        });
        // A broken or otherwise unstatable entry does not make its directory unreadable.
        let Ok(kind) = file_type else { continue };
        if kind.is_dir() && visit_subfolder {
            scan_episodes(&path, series, false);
        } else if kind.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    VIDEO_EXTENSIONS
                        .iter()
                        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
                })
            && let Some(stem) = path.file_stem()
        {
            // Keep the native path for I/O. Replacement characters are only parser input;
            // the display label still comes from the canonical series folder.
            for (season, number) in indexed_episodes(&stem.to_string_lossy()) {
                if season == 0 {
                    series.specials.insert(number);
                } else {
                    series.episodes.insert(Episode::new(season, number));
                }
            }
        }
    }
}

/// Covered episodes or seasons of a TV release, used to attribute a grabbed
/// release back to its library show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseCoverage {
    Episodes {
        tokens: Vec<String>,
        episodes: BTreeSet<Episode>,
    },
    Seasons {
        tokens: Vec<String>,
        seasons: BTreeSet<u32>,
    },
}

impl ReleaseCoverage {
    /// Normalized series tokens of the covered show.
    pub fn tokens(&self) -> &[String] {
        match self {
            Self::Episodes { tokens, .. } | Self::Seasons { tokens, .. } => tokens,
        }
    }

    /// True if this release covers the given regular episode.
    pub fn covers(&self, episode: &Episode) -> bool {
        match self {
            Self::Episodes { episodes, .. } => episodes.contains(episode),
            Self::Seasons { seasons, .. } => u32::try_from(episode.0.as_biguint())
                .ok()
                .is_some_and(|season| seasons.contains(&season)),
        }
    }

    fn into_tokens(self) -> Vec<String> {
        match self {
            Self::Episodes { tokens, .. } | Self::Seasons { tokens, .. } => tokens,
        }
    }
}

/// Series tokens and covered episodes or complete seasons for a TV release
/// (single episode, multi-episode range, or numbered season pack).
pub fn release_coverage(title: &str) -> Option<ReleaseCoverage> {
    let parsed = parsed_title(title);
    if let Some((tokens, season, _)) = release_episodes(parsed) {
        let episodes = indexed_episodes(parsed)
            .into_iter()
            .filter(|(ep_season, _)| *ep_season == season)
            .map(|(_, number)| Episode::new(season, number))
            .collect::<BTreeSet<_>>();
        return (!episodes.is_empty()).then_some(ReleaseCoverage::Episodes { tokens, episodes });
    }
    pack_seasons(parsed).map(|(tokens, seasons)| ReleaseCoverage::Seasons { tokens, seasons })
}

/// Series tokens for a TV release (single episode, multi-episode range, or
/// season pack), used to attribute a grabbed release back to its library show.
pub fn release_series_tokens(title: &str) -> Option<Vec<String>> {
    release_coverage(title).map(ReleaseCoverage::into_tokens)
}

/// Minimum missing frontier episodes in one season before Up Next falls back
/// to a season-wide search (catching season packs as well as single episodes).
pub const SEASON_PACK_FALLBACK_THRESHOLD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpNextSearchPlan {
    /// Search one exact episode (e.g. `Show S04E08`).
    Episode(Episode),
    /// Search the season (e.g. `Show S04`) to catch season packs when many
    /// episodes in that season have aired since the owned frontier.
    Season {
        season: Magnitude,
        episodes: Vec<Episode>,
    },
}

/// Choose between an exact episode search and a season-pack fallback for a
/// running show's sorted, unique ready episodes.
pub fn up_next_search_plan(ready_episodes: &[Episode]) -> Option<UpNextSearchPlan> {
    let first = ready_episodes.first()?;
    let season = &first.0;
    let in_season: Vec<Episode> = ready_episodes
        .iter()
        .take_while(|ep| &ep.0 == season)
        .cloned()
        .collect();
    if in_season.len() >= SEASON_PACK_FALLBACK_THRESHOLD
        && u32::try_from(season.as_biguint()).is_ok()
    {
        Some(UpNextSearchPlan::Season {
            season: season.clone(),
            episodes: in_season,
        })
    } else {
        Some(UpNextSearchPlan::Episode(first.clone()))
    }
}

/// Format sorted, unique episodes into compact contiguous ranges per season,
/// e.g. `["S04E08–E10", "S05E01"]`.
pub fn format_episode_ranges(episodes: &[Episode]) -> Vec<String> {
    let mut ranges = Vec::new();
    let mut iter = episodes.iter().peekable();
    while let Some(Episode(season, first)) = iter.next() {
        let mut numbers = vec![first];
        while let Some(Episode(_, number)) = iter.next_if(|Episode(s, _)| s == season) {
            numbers.push(number);
        }
        let mut numbers = numbers.into_iter().peekable();
        while let Some(start) = numbers.next() {
            let mut end = start;
            while let Some(next) =
                numbers.next_if(|next| end.as_biguint() + 1u32 == *next.as_biguint())
            {
                end = next;
            }
            if start == end {
                ranges.push(format!("S{season:02}E{start:02}"));
            } else {
                ranges.push(format!("S{season:02}E{start:02}–E{end:02}"));
            }
        }
    }
    ranges
}

/// Human summary for all aired-but-missing frontier episodes of a running show:
/// `S01E04` for one episode, `S04E08–E10 (3 aired)` for multiple.
pub fn format_ready_summary(ready_episodes: &[Episode]) -> Option<String> {
    let count = ready_episodes.len();
    if count == 0 {
        return None;
    }
    let ranges = format_episode_ranges(ready_episodes);
    if count == 1 {
        return ranges.into_iter().next();
    }
    let shown = if ranges.len() > 3 {
        format!("{}, …", ranges[..3].join(", "))
    } else {
        ranges.join(", ")
    };
    Some(format!("{shown} ({count} aired)"))
}

#[derive(Debug, PartialEq, Eq)]
pub struct EpisodeProgress {
    pub missing: BTreeSet<Episode>,
    pub backlog: Vec<Episode>,
    pub ready: Option<Episode>,
    pub ready_episodes: Vec<Episode>,
    pub upcoming: Vec<(NaiveDate, Episode)>,
    pub dates_incomplete: bool,
}

impl EpisodeProgress {
    pub fn future(&self) -> Option<&(NaiveDate, Episode)> {
        self.upcoming.first()
    }
}

/// Separate gaps before the owned frontier from the aired episodes after the
/// owned frontier of a running series.
pub fn episode_progress(
    schedule: &ShowSchedule,
    owned: &BTreeSet<Episode>,
    today: NaiveDate,
) -> EpisodeProgress {
    let coverage = schedule.episode_coverage(today);
    let missing: BTreeSet<_> = coverage.aired.difference(owned).cloned().collect();
    let frontier = owned.last();
    let backlog = missing
        .iter()
        .take_while(|&ep| frontier.is_some_and(|last| ep <= last))
        .cloned()
        .collect();
    let ready_episodes: Vec<Episode> = frontier
        .filter(|_| schedule.status() == Some("Running"))
        .map(|frontier| {
            missing
                .range((
                    std::ops::Bound::Excluded(frontier),
                    std::ops::Bound::Unbounded,
                ))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let ready = ready_episodes.first().cloned();
    let mut upcoming = schedule
        .airdates()
        .range(Episode::new(1, 0)..)
        .filter(|&(_, day)| *day > today)
        .map(|(ep, &day)| (day, ep.clone()))
        .collect::<Vec<_>>();
    upcoming.sort_unstable();
    let dates_incomplete = (coverage.aired.is_empty() && upcoming.is_empty())
        || schedule
            .known_episodes()
            .range(Episode::new(1, 0)..)
            .any(|ep| !schedule.airdates().contains_key(ep));
    EpisodeProgress {
        missing,
        backlog,
        ready,
        ready_episodes,
        upcoming,
        dates_incomplete,
    }
}

/// Movie and TV ownership behind one overlay, with status cached against immutable snapshots.
#[derive(Debug, Default)]
pub struct LibraryScan {
    movies: Option<LibraryIndex>,
    episodes: Option<EpisodeIndex>,
    status: Mutex<StatusCache>,
}

#[derive(Debug, Default)]
struct StatusCache {
    schedule: Option<ShowSchedule>,
    fitted: BTreeMap<(NaiveDate, usize), Arc<str>>,
}

impl LibraryScan {
    pub fn new(movies: Option<LibraryIndex>, episodes: Option<EpisodeIndex>) -> Self {
        Self {
            movies,
            episodes,
            status: Mutex::default(),
        }
    }

    pub fn episodes(&self) -> Option<&EpisodeIndex> {
        self.episodes.as_ref()
    }

    pub fn match_title(
        &self,
        title: &str,
        schedule: Option<&ShowSchedule>,
        today: Option<NaiveDate>,
    ) -> Option<String> {
        let title = parsed_title(title);
        if let Some(index) = self.episodes() {
            if let Some(schedule) = schedule
                && let Some((tokens, seasons)) = pack_seasons(title)
                && tokens == schedule.tokens()
                && let Some(series) = index.series.get(&tokens)
            {
                let coverage = schedule.episode_coverage(today.unwrap_or_else(local_today));
                if seasons.iter().all(|&season| {
                    coverage
                        .complete_seasons
                        .get(&Magnitude::from(u64::from(season)))
                        .is_some_and(|episodes| episodes.is_subset(series.episodes()))
                }) {
                    return Some(format!(
                        "{} - {} (complete)",
                        series.name,
                        kind_marker(title, true)
                    ));
                }
            }
            if let Some(label) = index.match_title(title) {
                return Some(label);
            }
        }
        let movies = self.movies.as_ref()?;
        // Never match episode-shaped releases or recognized packs to a same-named movie.
        if has_episode_marker(title) || release_kind(title) == Kind::Pack {
            return None;
        }
        movies.match_title(title).map(str::to_owned)
    }

    pub fn show_status(
        &self,
        schedule: Option<&ShowSchedule>,
        today: NaiveDate,
        width: usize,
    ) -> Option<Arc<str>> {
        let episodes = self.episodes()?;
        let mut cache = self.status.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(schedule) = schedule else {
            *cache = StatusCache::default();
            return None;
        };
        if !cache
            .schedule
            .as_ref()
            .is_some_and(|old| old.same_snapshot(schedule))
        {
            *cache = StatusCache {
                schedule: Some(schedule.clone()),
                fitted: BTreeMap::new(),
            };
        }
        Some(
            cache
                .fitted
                .entry((today, width))
                .or_insert_with(|| {
                    render_status(
                        schedule,
                        episodes.series.get(schedule.tokens()),
                        today,
                        width,
                    )
                    .into()
                })
                .clone(),
        )
    }

    pub fn describe(&self) -> Option<String> {
        let mut parts = Vec::new();
        if let Some(index) = &self.movies {
            parts.push(describe_count(index.count, "film"));
        }
        if let Some(index) = &self.episodes {
            parts.push(describe_count(index.episode_count(), "episode"));
        }
        (!parts.is_empty()).then(|| format!("library {}", parts.join(" + ")))
    }
}

fn describe_count(count: usize, noun: &str) -> String {
    format!(
        "{} {noun}{}",
        grouped(count as u64),
        if count == 1 { "" } else { "s" }
    )
}

fn render_status(
    schedule: &ShowSchedule,
    series: Option<&Series>,
    today: NaiveDate,
    width: usize,
) -> String {
    let coverage = schedule.episode_coverage(today);
    let aired = &coverage.aired;
    let empty = BTreeSet::new();
    let owned = series.map_or(&empty, Series::episodes);
    let progress = episode_progress(schedule, owned, today);
    let tail = if let Some((day, Episode(season, episode))) = progress.future() {
        format!(" · next S{season:02}E{episode:02} {day}")
    } else if schedule.status() == Some("Ended") {
        " · ended".to_owned()
    } else {
        String::new()
    };
    let prefix = format!("{} · ", terminal_text(schedule.name()));
    let count = aired.len();
    let body = if series.is_some_and(Series::is_incomplete) {
        "library scan incomplete".to_owned()
    } else if aired.is_empty() {
        if progress.future().is_some() {
            "no known episodes aired"
        } else {
            "episode dates unavailable"
        }
        .to_owned()
    } else if owned.is_empty() {
        format!("not in library · {count} aired")
    } else if progress.missing.is_empty() && progress.dates_incomplete {
        format!("{count} of {count} known aired · other dates unknown")
    } else if progress.missing.is_empty() {
        format!("library complete: {count} of {count} aired")
    } else {
        let new = progress.backlog.is_empty();
        let count = progress.missing.len();
        let lead = if new {
            format!("{prefix}new: ")
        } else {
            format!("{prefix}missing {count}: ")
        };
        let latest = progress
            .missing
            .iter()
            .filter_map(|ep| schedule.airdates().get(ep))
            .max();
        let groups = episode_groups(progress.missing.iter(), aired.iter());
        // Python measures each joined line with Rich, not the sum of its parts.
        if let Some(latest) = latest {
            let dated = format!(" ({} {latest})", if new { "aired" } else { "latest aired" });
            let budget = width.saturating_sub(cell_len(&format!("{lead}{dated}{tail}")));
            if let Some(labels) = fit_episode_groups(&groups, budget) {
                return format!("{lead}{labels}{dated}{tail}");
            }
        }
        let budget = width.saturating_sub(cell_len(&format!("{lead}{tail}")));
        if let Some(labels) = fit_episode_groups(&groups, budget) {
            return format!("{lead}{labels}{tail}");
        }
        format!("{} {count}", if new { "new" } else { "missing" })
    };
    ellipsize(&format!("{prefix}{body}{tail}"), width)
}

/// Compress missing episodes against the aired list; both streams are sorted and unique.
fn episode_groups<'a>(
    missing: impl Iterator<Item = &'a Episode>,
    aired: impl Iterator<Item = &'a Episode>,
) -> Vec<(String, usize)> {
    let mut groups = Vec::new();
    let mut all = aired.peekable();
    let mut missing = missing.peekable();
    while let Some(Episode(season, first)) = missing.next() {
        let numbers: Vec<_> = std::iter::once(first)
            .chain(std::iter::from_fn(|| {
                missing
                    .next_if(|Episode(s, _)| s == season)
                    .map(|Episode(_, number)| number)
            }))
            .collect();
        while all.next_if(|Episode(s, _)| s < season).is_some() {}
        let mut count = 0;
        while all.next_if(|Episode(s, _)| s == season).is_some() {
            count += 1;
        }
        if count == numbers.len() {
            groups.push((format!("S{season:02} (all {count})"), count));
            continue;
        }
        // Check adjacency without expanding any ranges or narrowing the coordinates.
        let mut numbers = numbers.into_iter().peekable();
        while let Some(start) = numbers.next() {
            let mut end = start;
            let mut count = 1;
            while let Some(next) =
                numbers.next_if(|next| end.as_biguint() + 1u32 == *next.as_biguint())
            {
                end = next;
                count += 1;
            }
            let label = if start == end {
                format!("S{season:02}E{start:02}")
            } else {
                format!("S{season:02}E{start:02}–E{end:02}")
            };
            groups.push((label, count));
        }
    }
    groups
}

fn fit_episode_groups(groups: &[(impl AsRef<str>, usize)], budget: usize) -> Option<String> {
    // Measure each candidate once; only allocate and join the winning prefix.
    let mut omitted: usize = groups.iter().map(|(_, count)| count).sum();
    let mut used = 0;
    let mut best = None;
    for (i, (label, count)) in groups.iter().enumerate() {
        used += cell_len(label.as_ref()) + if i == 0 { 0 } else { 2 };
        if used > budget {
            break;
        }
        omitted -= count;
        let suffix_width = omitted.checked_ilog10().map_or(0, |order| {
            let digits = order as usize + 1;
            ", + more".len() + digits
        });
        if used + suffix_width <= budget {
            best = Some((i + 1, omitted));
        }
    }
    let (len, omitted) = best?;
    let mut fitted = groups[..len]
        .iter()
        .map(|(label, _)| label.as_ref())
        .collect::<Vec<_>>()
        .join(", ");
    if omitted > 0 {
        fitted.push_str(&format!(", +{omitted} more"));
    }
    Some(fitted)
}

/// Paths to index and whether each was explicitly configured.
#[derive(Clone, Debug, Default)]
pub struct LibraryRoots {
    pub movies_dir: Option<PathBuf>,
    pub movies_dir_explicit: bool,
    pub tv_dir: Option<PathBuf>,
    pub tv_dir_explicit: bool,
}

/// Scan configured roots, returning warnings only for unreadable explicit paths.
pub fn scan_libraries(roots: &LibraryRoots) -> (LibraryScan, Vec<String>) {
    let mut warnings = Vec::new();
    let movies = roots.movies_dir.as_deref().and_then(|path| {
        let index = LibraryIndex::scan(path);
        if index.is_none() && roots.movies_dir_explicit {
            warnings.push(scan_warning("movie", path));
        }
        index
    });
    let episodes = roots.tv_dir.as_deref().and_then(|path| {
        let index = EpisodeIndex::scan(path);
        if index.is_none() && roots.tv_dir_explicit {
            warnings.push(scan_warning("TV", path));
        }
        index
    });
    (LibraryScan::new(movies, episodes), warnings)
}

fn scan_warning(kind: &str, path: &Path) -> String {
    format!(
        "{kind} library check skipped: {} is not a readable directory",
        terminal_text(&path.to_string_lossy())
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{
        Episode, ReleaseCoverage, UpNextSearchPlan, episode_groups, fit_episode_groups,
        format_episode_ranges, format_ready_summary, release_coverage, release_series_tokens,
        up_next_search_plan,
    };

    #[test]
    fn ready_summary_and_search_plan_handle_single_multi_and_season_pack_fallback() {
        assert_eq!(format_ready_summary(&[]), None);
        assert_eq!(up_next_search_plan(&[]), None);

        let one = vec![Episode::new(4, 8)];
        assert_eq!(format_ready_summary(&one).as_deref(), Some("S04E08"));
        assert_eq!(
            up_next_search_plan(&one),
            Some(UpNextSearchPlan::Episode(Episode::new(4, 8)))
        );

        let two = vec![Episode::new(4, 8), Episode::new(4, 9)];
        assert_eq!(
            format_ready_summary(&two).as_deref(),
            Some("S04E08–E09 (2 aired)")
        );
        assert_eq!(
            up_next_search_plan(&two),
            Some(UpNextSearchPlan::Episode(Episode::new(4, 8)))
        );

        let three = vec![Episode::new(4, 8), Episode::new(4, 9), Episode::new(4, 10)];
        assert_eq!(
            format_ready_summary(&three).as_deref(),
            Some("S04E08–E10 (3 aired)")
        );
        assert_eq!(
            up_next_search_plan(&three),
            Some(UpNextSearchPlan::Season {
                season: 4u64.into(),
                episodes: three.clone(),
            })
        );

        let cross = vec![Episode::new(3, 10), Episode::new(4, 1), Episode::new(4, 2)];
        assert_eq!(format_episode_ranges(&cross), ["S03E10", "S04E01–E02"]);
        assert_eq!(
            format_ready_summary(&cross).as_deref(),
            Some("S03E10, S04E01–E02 (3 aired)")
        );
        // Only 1 episode missing in season 3 -> search exact S03E10 rather than whole S03 pack.
        assert_eq!(
            up_next_search_plan(&cross),
            Some(UpNextSearchPlan::Episode(Episode::new(3, 10)))
        );

        assert_eq!(
            release_series_tokens("Bravo S01E04 1080p ENG"),
            Some(vec!["bravo".to_owned()])
        );
        assert_eq!(
            release_series_tokens("Trio S04 Complete 1080p WEB-DL"),
            Some(vec!["trio".to_owned()])
        );
        assert_eq!(release_series_tokens("Dune 2021 2160p WEB-DL"), None);

        assert_eq!(
            release_coverage("Bravo S01E04-E05 1080p ENG"),
            Some(ReleaseCoverage::Episodes {
                tokens: vec!["bravo".to_owned()],
                episodes: [Episode::new(1, 4), Episode::new(1, 5)]
                    .into_iter()
                    .collect(),
            })
        );
        assert_eq!(
            release_coverage("Trio S04-S05 Complete 1080p WEB-DL"),
            Some(ReleaseCoverage::Seasons {
                tokens: vec!["trio".to_owned()],
                seasons: [4, 5].into_iter().collect(),
            })
        );
        assert_eq!(release_coverage("Trio S04 Part 1 1080p WEB-DL"), None);
        assert_eq!(release_coverage("Trio Complete Series 1080p WEB-DL"), None);
        assert_eq!(release_coverage("Bravo S01E04a 1080p ENG"), None);
        // Sparse and reversed runs validate cleanly but attribute only explicitly indexed episodes.
        assert_eq!(
            release_coverage("Bravo S01E02E04 1080p ENG"),
            Some(ReleaseCoverage::Episodes {
                tokens: vec!["bravo".to_owned()],
                episodes: [Episode::new(1, 2), Episode::new(1, 4)]
                    .into_iter()
                    .collect(),
            })
        );
        assert_eq!(
            release_coverage("Bravo S01E05-E01 1080p ENG"),
            Some(ReleaseCoverage::Episodes {
                tokens: vec!["bravo".to_owned()],
                episodes: [Episode::new(1, 5)].into_iter().collect(),
            })
        );
    }

    #[test]
    fn large_episode_status_groups_once_and_measures_only_the_needed_prefix() {
        let aired: Vec<_> = (1..=60)
            .flat_map(|s| (1..=250).map(move |e| Episode::new(s, e)))
            .collect();
        let missing = aired.iter().skip(1).step_by(2);
        let (mut missing_visits, mut aired_visits) = (0, 0);
        let groups = episode_groups(
            missing.inspect(|_| missing_visits += 1),
            aired.iter().inspect(|_| aired_visits += 1),
        );
        assert_eq!((missing_visits, aired_visits), (7_500, 15_000));

        struct CountedLabel<'a>(&'a str, &'a Cell<usize>);
        impl AsRef<str> for CountedLabel<'_> {
            fn as_ref(&self) -> &str {
                self.1.set(self.1.get() + self.0.len());
                self.0
            }
        }
        let bytes_read = Cell::new(0);
        let groups: Vec<_> = groups
            .iter()
            .map(|(label, count)| (CountedLabel(label, &bytes_read), *count))
            .collect();
        assert_eq!(
            fit_episode_groups(&groups, 43).as_deref(),
            Some("S01E02, S01E04, S01E06, S01E08, +7496 more")
        );
        // Four labels fit; allow reading six to find the cutoff, then four
        // more to join the result. Do not process the 7,000+ omitted labels.
        assert!(bytes_read.get() <= 10 * "S01E02".len());
    }
}
