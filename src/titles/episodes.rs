use fancy_regex::Captures;
use icu_properties::{CodePointMapData, props::NumericType};

use super::{decimal, parsed_title, pattern, title_tokens};

// Consume the whole run, including scene/FileBot hyphenated and repeated
// episode numbers. Bare endpoints cannot run into a codec or resolution.
macro_rules! episode_token {
    () => {
        r"[Ee]\d{1,3}"
    };
}
pattern!(
    /// Pattern for a contiguous `SxxEyy` run; captures `season` and `episodes`.
    /// A match can be partial. Use [`release_episodes`] for a checked identity.
    pub EPISODE_PATTERN: fancy_regex = concat!(
    r"[Ss](?P<season>\d{1,2})(?P<episodes>", episode_token!(),
    r"(?:[\s._-]*", episode_token!(), r"|-\d{1,3}(?![\dA-Za-z]))*)"
));
pattern!(pub(super) LOOSE_EPISODE: fancy_regex = concat!(r"(?<![A-Za-z0-9])", episode_token!()));
pattern!(
    /// Detects a truncated number, unparsed range, or part letter at the start
    /// of the suffix immediately after an [`EPISODE_PATTERN`] match.
    pub EPISODE_TRAILING_AMBIGUITY: fancy_regex = r"\A(?:\d|-\d|[A-Za-z](?!\d))"
);
pattern!(EPISODE_NUMBER: regex = r"\d{1,3}");
const MAX_EPISODE_SPAN: u32 = 12;

/// Checks for any episode-shaped marker, even one too ambiguous to identify.
pub fn has_episode_marker(title: &str) -> bool {
    EPISODE_PATTERN
        .is_match(parsed_title(title))
        .unwrap_or(false)
}

pub(super) fn written_episodes(found: &Captures<'_>) -> Option<(u32, Vec<u32>)> {
    let season = decimal(found.name("season")?.as_str())?;
    let episodes = EPISODE_NUMBER
        .find_iter(found.name("episodes")?.as_str())
        .map(|number| decimal(number.as_str()))
        .collect::<Option<Vec<_>>>()?;
    Some((season, episodes))
}

/// Expands [`EPISODE_PATTERN`] captures to `(season, episodes)`, from the
/// minimum to maximum written number inclusive (including sparse runs).
/// Returns `None` for invalid captures or endpoints more than 12 apart.
/// This is for release matching; use [`indexed_episodes`] for files.
pub fn episode_span(found: &Captures<'_>) -> Option<(u32, Vec<u32>)> {
    let (season, written) = written_episodes(found)?;
    let (first, last) = (*written.iter().min()?, *written.iter().max()?);
    (last - first <= MAX_EPISODE_SPAN).then(|| (season, (first..=last).collect()))
}

fn has_additional_markers(title: &str, start: usize) -> bool {
    // Look behind from the original offsets; slicing here could turn an
    // embedded E into a whole marker.
    !matches!(EPISODE_PATTERN.find_from_pos(title, start), Ok(None))
        || !matches!(LOOSE_EPISODE.find_from_pos(title, start), Ok(None))
}

pub(super) fn reject_episode_identity(title: &str, end: usize) -> bool {
    title[end..].chars().next().is_some_and(|c| {
        matches!(
            CodePointMapData::<NumericType>::new().get(c),
            NumericType::Digit | NumericType::Decimal
        )
    }) || has_additional_markers(title, end)
}

/// Normalized series tokens, season, and inclusive episode span.
pub type ReleaseEpisodes = (Vec<String>, u32, Vec<u32>);

/// Reads the series tokens before one complete episode run, then returns its
/// season and inclusive span. Returns `None` for missing series text, extra
/// episode markers, an ambiguous suffix, or a span too wide to trust.
pub fn release_episodes(title: &str) -> Option<ReleaseEpisodes> {
    let probe = parsed_title(title);
    let found = EPISODE_PATTERN.captures(probe).ok()??;
    let marker = found.get(0)?;
    if has_additional_markers(probe, marker.end())
        || EPISODE_TRAILING_AMBIGUITY
            .is_match(&probe[marker.end()..])
            .ok()?
    {
        return None;
    }
    let series = title_tokens(&probe[..marker.start()]);
    if series.is_empty() {
        return None;
    }
    let (season, episodes) = episode_span(&found)?;
    Some((series, season, episodes))
}

/// One exact episode identity to look for in release titles.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EpisodeTarget {
    /// Series name normalized with [`title_tokens`].
    pub series: Vec<String>,
    /// Required season number.
    pub season: u32,
    /// Required episode number within that season.
    pub episode: u32,
}

impl EpisodeTarget {
    /// Requires a clean matching series and season plus positive evidence of
    /// the episode; does not fill gaps in sparse lists.
    pub fn matches(&self, title: &str) -> bool {
        release_episodes(title).is_some_and(|(series, season, _)| {
            series == self.series
                && season == self.season
                && indexed_episodes(title).contains(&(season, self.episode))
        })
    }
}

/// Returns `(season, episode)` pairs stated by the first marker in a library
/// filename stem. Only a forward hyphenated pair expands to a range (and
/// only up to a difference of 12); other runs are literal, and reversed or
/// overwide pairs contribute only their first episode. Ambiguous suffixes
/// yield no pairs. Unlike [`release_episodes`], this never fills sparse lists.
pub fn indexed_episodes(stem: &str) -> Vec<(u32, u32)> {
    let stem = parsed_title(stem);
    let Ok(Some(found)) = EPISODE_PATTERN.captures(stem) else {
        return Vec::new();
    };
    let Some(marker) = found.get(0) else {
        return Vec::new();
    };
    if EPISODE_TRAILING_AMBIGUITY
        .is_match(&stem[marker.end()..])
        .unwrap_or(true)
    {
        return Vec::new();
    }
    let Some((season, numbers)) = written_episodes(&found) else {
        return Vec::new();
    };
    // Only a hyphenated pair is a range; literal lists never invent an
    // intermediate episode, and reversed/absurd ranges index the first only.
    if let [first, last] = numbers[..]
        && found["episodes"].contains('-')
    {
        let end = if last > first && last - first <= MAX_EPISODE_SPAN {
            last
        } else {
            first
        };
        return (first..=end).map(|number| (season, number)).collect();
    }
    numbers.into_iter().map(|number| (season, number)).collect()
}
