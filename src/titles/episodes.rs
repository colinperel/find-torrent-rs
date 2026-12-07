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
pattern!(pub EPISODE_PATTERN: fancy_regex = concat!(
    r"[Ss](?P<season>\d{1,2})(?P<episodes>", episode_token!(),
    r"(?:[\s._-]*", episode_token!(), r"|-\d{1,3}(?![\dA-Za-z]))*)"
));
pattern!(pub(super) LOOSE_EPISODE: fancy_regex = concat!(r"(?<![A-Za-z0-9])", episode_token!()));
pattern!(pub EPISODE_TRAILING_AMBIGUITY: fancy_regex = r"\A(?:\d|-\d|[A-Za-z](?!\d))");
pattern!(EPISODE_NUMBER: regex = r"\d{1,3}");
const MAX_EPISODE_SPAN: u32 = 12;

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

/// All episodes the run could contain, inclusive even for a sparse enumeration.
/// Do not use for indexing: it can name episodes that are not on disk.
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EpisodeTarget {
    pub series: Vec<String>,
    pub season: u32,
    pub episode: u32,
}

impl EpisodeTarget {
    pub fn matches(&self, title: &str) -> bool {
        release_episodes(title).is_some_and(|(series, season, _)| {
            series == self.series
                && season == self.season
                && indexed_episodes(title).contains(&(season, self.episode))
        })
    }
}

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
