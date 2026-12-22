use std::{collections::BTreeSet, fmt};

use super::episodes::{LOOSE_EPISODE, reject_episode_identity, written_episodes};
use super::seasons::{
    SEASON_BARE, SEASON_CHAIN, SeasonChain, query_season, query_show, season_markers,
};
use super::tokens::WORD_TOKEN;
use super::{EPISODE_PATTERN, decimal, has_episode_marker, parsed_title, pattern, title_tokens};

/// Title evidence about whether a release is a pack or a single episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A season marker or explicit complete series/season wording.
    Pack,
    /// One episode marker identifying a single episode.
    Episode,
    /// No clear evidence for either, including multi-episode runs.
    Unknown,
}

/// Which known kinds to keep; unknown releases always remain eligible.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KindFilter {
    /// Keep all releases.
    #[default]
    All,
    /// Exclude known single episodes.
    Packs,
    /// Exclude known packs.
    Episodes,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pack => "pack",
            Self::Episode => "episode",
            Self::Unknown => "unknown",
        })
    }
}

impl fmt::Display for KindFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::All => "all",
            Self::Packs => "packs",
            Self::Episodes => "episodes",
        })
    }
}

pattern!(COMPLETE_SERIES: fancy_regex = r"(?i)\b(?:complete[ ._-]+(?:ser[iİı]es|seasons?)|(?:ser[iİı]es|seasons?)[ ._-]+complete)\b");
pattern!(KIND_EPISODE_CLUE: fancy_regex = r"(?i)\b(?:ep[iİı]sodes?|eps?)\s*\(?\s*\d+(?:v\d+)?\b");
pattern!(KIND_SEASON_EPISODE_CLUE: fancy_regex = concat!(
    r"(?i)\b(?P<marker>s\d{1,2}|season[ ._]*\d{1,2}|\d{1,2}(?:st|nd|rd|th)[ ._]+season)",
    r"(?P<separator>[\s._]*\)[\s._]*(?:[-–—][\s._]*)?|[\s._]+(?:[-–—][\s._]+)?)",
    r"(?P<tail>\d[^\s)]*)"
));
pattern!(ORDINAL_SEASON: fancy_regex = r"(?i)\b\d{1,2}(?:st|nd|rd|th)[ ._]+season\b");
// Only real layouts: `5.6CH` and `5.1.0` are an episode before its audio.
pattern!(SEASON_TAIL_METADATA: fancy_regex = r"(?i)\A(?:19\d{2}|20\d{2}|\d+b[iİı]t|\d\.(?!1\.0(?:ch)?(?![\pL\pN]))[01]ch|[57]\.(?!1\.0(?:ch)?(?![\pL\pN]))1|2\.0)(?![\pL\pN])");
pattern!(BARE_RESOLUTION: fancy_regex = r"\A(?:2160|1080|720)(?![\pL\pN])");
pattern!(EPISODE_CANDIDATE: fancy_regex = r"(?i)\A(\d+)(?:v\d+)?(?=\z|[^\pL\pN])");
pattern!(DIGITS: regex = r"\d+");
pattern!(PLAIN_SEP: regex = r"\A[\s.]+\z");
pattern!(PARTIAL_PACK_CLUE: fancy_regex = concat!(
    r"(?i)\b(?:(?:parts?|vol(?:ume)?s?|cours?|d[iİı]s[ck]s?|batch(?:es)?)\d*|",
    r"pt[ ._-]*\d+|plus|[iİı]ncl(?:ud[iİı]ng)?|w[iİı]th|ost|soundtracks?|",
    r"part[iİı]al|halves|half|spec[iİı]als?|extras?|bonus|featurettes?|features|ova|oav|",
    r"deleted|beh[iİı]nd|[iİı]nterv[iİı]ews?|bloopers?|outtakes?|mak[iİı]ng[ ._-]+of|",
    r"mov[iİı]es?|f[iİı]lms?|web[iİı]sodes?|m[iİı]n[iİı]sodes?|p[iİı]lots?|commentary|shorts?|gag[ ._-]+reel)\b"
));
pattern!(BUNDLE_CONNECTOR: fancy_regex = r"(?i)(?<![\pL\pN_])\+(?![\pL\pN_])|&|(?:^|[^\pL\pN])and(?:\z|[^\pL\pN])");
pattern!(NUMERIC_RANGE: fancy_regex = r"(?<![\pL\pN_])\d{1,3}\s*[-–—]\s*\d{1,3}(?![\pL\pN_])");
pattern!(VERSION_SUFFIX: fancy_regex = r"(?i)\Av\d+(?![\pL\pN_])");

// Exclusion clues only, not a second episode parser. Preserve dotted audio
// tails while probing loose season/episode combinations.
pub(super) fn has_loose_episode(title: &str) -> bool {
    let words = title.replace(['.', '_', '–', '—', '-'], " ");
    if !matches!(LOOSE_EPISODE.is_match(&words), Ok(false))
        || !matches!(KIND_EPISODE_CLUE.is_match(&words), Ok(false))
    {
        return true;
    }
    // Underscores separate tokens here too: `_S02_05_` reads as `.S02.05.`.
    let probe = title.replace('_', " ");
    for found in KIND_SEASON_EPISODE_CLUE.captures_iter(&probe) {
        let Ok(found) = found else { return true };
        let tail = &found["tail"];
        let separator = &found["separator"];
        if SEASON_TAIL_METADATA.is_match(tail).unwrap_or(false)
            || (!separator.contains(['-', '–', '—'])
                && BARE_RESOLUTION.is_match(tail).unwrap_or(false))
        {
            continue;
        }
        if let Ok(Some(candidate)) = EPISODE_CANDIDATE.captures(tail) {
            let season = DIGITS
                .find(&found["marker"])
                .and_then(|m| decimal(m.as_str()));
            let endpoint = decimal(&candidate[1]);
            // Only a plain list with another explicit season endpoint
            // disambiguates a pack. A dash/parenthesis could name episodes.
            if PLAIN_SEP.is_match(separator)
                && endpoint.is_some()
                && endpoint != season
                && SEASON_BARE
                    .captures_iter(&probe)
                    .map_while(Result::ok)
                    .any(|other| {
                        other
                            .get(0)
                            .zip(found.get(0))
                            .is_some_and(|(other, found)| other.start() != found.start())
                            && decimal(&other[1]) == endpoint
                    })
            {
                continue;
            }
            return true;
        }
    }
    false
}

/// Classifies a release without assuming that a multi-episode run is a pack.
/// Pack classification alone does not claim complete season ownership.
pub fn release_kind(title: &str) -> Kind {
    let probe = parsed_title(title);
    match EPISODE_PATTERN.captures(probe) {
        Ok(Some(found)) => {
            if found
                .get(0)
                .is_none_or(|m| reject_episode_identity(probe, m.end()))
                || written_episodes(&found)
                    .is_none_or(|(_, numbers)| numbers.windows(2).any(|pair| pair[0] != pair[1]))
            {
                return Kind::Unknown;
            }
            return Kind::Episode;
        }
        Err(_) => return Kind::Unknown,
        Ok(None) => {}
    }
    if has_loose_episode(probe) {
        return Kind::Unknown;
    }
    let (marked, ranges) = season_markers(probe);
    if !marked.is_empty() || !ranges.is_empty() || COMPLETE_SERIES.is_match(probe).unwrap_or(false)
    {
        Kind::Pack
    } else {
        Kind::Unknown
    }
}

/// Whether the title names an episode, a pack or any season, even if too
/// ambiguous to classify or cover. An episode number alone is not enough:
/// films use those too (`Star Wars Episode 1`).
pub(crate) fn has_tv_evidence(title: &str) -> bool {
    let probe = parsed_title(title);
    has_episode_marker(probe)
        || release_kind(probe) == Kind::Pack
        || !season_markers(probe).0.is_empty()
        || (has_loose_episode(probe)
            && ORDINAL_SEASON
                .is_match(&probe.replace('_', " "))
                .unwrap_or(true))
}

/// Returns exact series tokens and explicitly covered seasons of a numbered
/// pack, expanding inclusive ranges. Partial packs, added content, ambiguous
/// bundles, and unnumbered complete-series packs return `None`.
pub fn pack_seasons(title: &str) -> Option<(Vec<String>, BTreeSet<u32>)> {
    if release_kind(title) != Kind::Pack {
        return None;
    }
    let name = query_show(title)?;
    let probe = parsed_title(title).replace('_', " ");
    let tail_start = probe
        .char_indices()
        .nth(name.chars().count())
        .map_or(probe.len(), |(i, _)| i);
    let tail = &probe[tail_start..];
    if PARTIAL_PACK_CLUE.is_match(tail).ok()? {
        return None;
    }
    let chain = SeasonChain::read(tail, &SEASON_CHAIN.captures(tail).ok()??)?;
    let marked = chain.expanded();
    let mut end = chain.end;
    // Additional markers must be part of the same expression or an
    // adjacent equivalent expression, not a different appended title.
    while let Some(later) = SEASON_CHAIN.captures_from_pos(tail, end).ok()? {
        let chain = SeasonChain::read(tail, &later)?;
        if !tail[end..later.get(0)?.start()]
            .trim_matches([' ', '.', '_', '-'])
            .is_empty()
            || chain.expanded() != marked
        {
            return None;
        }
        end = chain.end;
    }
    // Only text beyond those equivalent expressions can add other content.
    let remainder = &tail[end..];
    if BUNDLE_CONNECTOR.is_match(remainder).ok()? || NUMERIC_RANGE.is_match(remainder).ok()? {
        return None;
    }
    (!marked.is_empty()).then(|| (title_tokens(&name), marked))
}

/// Immutable browsing evidence only. Not a manifest, identity or ownership claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparablePack {
    pub name: String,
    pub year: Option<u16>,
    pub season: u32,
    pub extras: bool,
}

pattern!(EXTRAS: regex = r"(?i)\s+\+\s+extras\s*\z");
pattern!(PACK_MARKER: regex = r"(?i)\A(?:season[ ._-]*|s)([0-9]{1,2})\b");
pattern!(RELEASE_GROUP: regex = r"\A-[A-Z][A-Z0-9]{0,19}\z");

pub(crate) fn comparable_pack(raw: &str, tokens: &[super::QualityToken]) -> Option<ComparablePack> {
    if parsed_title(raw).len() != raw.len() {
        return None;
    }
    let extras = EXTRAS.find(raw);
    let title = &raw[..extras.map_or(raw.len(), |m| m.start())];
    let (_, seasons) = pack_seasons(title)?;
    let season = query_season(title)?;
    if season == 0 || seasons.len() != 1 {
        return None;
    }
    let probe = title.replace('_', " ");
    let start = SEASON_CHAIN.find(&probe).ok()??.start();
    let prefix = probe[..start].trim_matches([' ', '.', '-']);
    let (name, year) = match super::TitleYear::split(prefix) {
        Some((super::TitleYear(name, year), "")) if prefix.ends_with([')', ']']) => {
            (name, Some(year))
        }
        _ => (super::tokens::media_name(prefix), None),
    };
    if !WORD_TOKEN.is_match(&name) || COMPLETE_SERIES.is_match(prefix).ok()? {
        return None;
    }

    // Accept an adjacent restatement (Season 3 S03), not a list, range,
    // free-text subtitle or another title. Only consume known metadata.
    let mut tail = &probe[start..];
    for _ in 0..2 {
        let Some(marker) = PACK_MARKER.captures(tail) else {
            break;
        };
        if decimal(&marker[1])? != season {
            return None;
        }
        tail = tail[marker[0].len()..].trim_start_matches([' ', '.']);
    }
    let mut quality = false;
    while !tail.is_empty() {
        if quality && RELEASE_GROUP.is_match(tail) {
            break;
        }
        let offset = probe.len() - tail.len();
        if let Some(end) = tokens
            .iter()
            .filter(|t| t.start == offset)
            .map(|t| t.end)
            .max()
        {
            quality = true;
            tail = probe.get(end..)?;
        } else {
            let word = tail.split([' ', '.', '-']).next()?;
            if !matches!(
                word.to_ascii_lowercase().as_str(),
                "complete" | "eng" | "english" | "dual" | "multi"
            ) {
                return None;
            }
            tail = &tail[word.len()..];
        }
        tail = tail.trim_start_matches([' ', '.']);
    }
    Some(ComparablePack {
        name,
        year,
        season,
        extras: extras.is_some(),
    })
}

/// A presentation key, resolved against all comparable packs before filtering.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeasonKey {
    pub name: String,
    pub year: Option<u16>,
    pub season: u32,
}

/// Missing map entries mean undated; None means multiple explicit years.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct SeriesYears(std::collections::HashMap<String, Option<u16>>);

impl SeriesYears {
    pub fn collect<'a>(packs: impl Iterator<Item = &'a ComparablePack>) -> Self {
        let mut years = Self::default();
        for pack in packs {
            if let Some(year) = pack.year {
                years
                    .0
                    .entry(pack.name.clone())
                    .and_modify(|prior| {
                        if *prior != Some(year) {
                            *prior = None;
                        }
                    })
                    .or_insert(Some(year));
            }
        }
        years
    }

    /// The sole explicit series year, if known and unambiguous.
    pub fn unique_year(&self, name: &str) -> Option<u16> {
        self.0.get(name).copied().flatten()
    }

    pub fn ambiguous(&self, name: &str) -> bool {
        self.0.get(name) == Some(&None)
    }

    pub fn resolve(&self, pack: &ComparablePack) -> Option<SeasonKey> {
        let year = match (pack.year, self.0.get(&pack.name)) {
            (None, Some(None)) => return None,
            (None, Some(year)) => *year,
            (year, _) => year,
        };
        Some(SeasonKey {
            name: pack.name.clone(),
            year,
            season: pack.season,
        })
    }
}

/// Returns a display marker, or an empty string if none can be read. With
/// `full`, the final endpoint repeats its prefix (`S01–S03`, `S01E01–E03`);
/// otherwise that prefix is omitted. Disjoint season lists use `+`.
pub fn kind_marker(title: &str, full: bool) -> String {
    let probe = parsed_title(title);
    if let Ok(Some(found)) = EPISODE_PATTERN.captures(probe) {
        if found
            .get(0)
            .is_none_or(|m| reject_episode_identity(probe, m.end()))
        {
            return String::new();
        }
        let Some((season, numbers)) = written_episodes(&found) else {
            return String::new();
        };
        if let (Some(first), Some(last)) = (numbers.iter().min(), numbers.iter().max()) {
            let mut marker = format!("S{season:02}E{first:02}");
            if first != last {
                if full {
                    marker.push_str("–E");
                } else {
                    marker.push('–');
                }
                marker.push_str(&format!("{last:02}"));
            }
            return marker;
        }
    }
    if release_kind(title) != Kind::Pack {
        return String::new();
    }
    let (marked, ranges) = season_markers(title);
    if let (Some(&first), Some(&last)) = (marked.first(), marked.last()) {
        let mut marker = format!("S{first:02}");
        if first != last {
            let contiguous = (first..=last).all(|season| {
                marked.contains(&season)
                    || ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&season))
            });
            marker.push(if contiguous { '–' } else { '+' });
            if full {
                marker.push('S');
            }
            marker.push_str(&format!("{last:02}"));
        }
        return marker;
    }
    if title_tokens(title).iter().any(|word| word == "series") {
        "Series"
    } else {
        "Pack"
    }
    .to_owned()
}

fn leading_season_end(probe: &str) -> Option<usize> {
    let found = SEASON_CHAIN.captures(probe).ok()??;
    (found.get(0)?.start() == 0).then_some(SeasonChain::read(probe, &found)?.end)
}

/// Borrows the whole episode, season or complete-pack token at the start of
/// the title, preserving its spelling and recognized episode version suffix.
pub fn leading_kind_token(title: &str) -> Option<&str> {
    let probe = parsed_title(title);
    let end = if let Some(episode) = EPISODE_PATTERN.find(probe).ok()?.filter(|m| m.start() == 0) {
        episode.end()
            + VERSION_SUFFIX
                .find(&probe[episode.end()..])
                .ok()?
                .map_or(0, |m| m.end())
    } else if let Some(end) = leading_season_end(&probe.replace('_', " ")) {
        end
    } else {
        COMPLETE_SERIES
            .find(probe)
            .ok()?
            .filter(|m| m.start() == 0)?
            .end()
    };
    let tail = &probe[end..];
    if tail.starts_with('_') || WORD_TOKEN.find(tail).is_some_and(|m| m.start() == 0) {
        return None;
    }
    Some(&probe[..end])
}

/// Rejects only a known kind excluded by the filter; unknowns pass.
pub fn keeps_kind(title: &str, kind: KindFilter) -> bool {
    kind == KindFilter::All || kind.keeps(release_kind(title))
}

impl KindFilter {
    pub(crate) fn keeps(self, found: Kind) -> bool {
        !matches!(
            (self, found),
            (Self::Packs, Kind::Episode) | (Self::Episodes, Kind::Pack)
        )
    }
}

/// Defaults to packs for a query with one clear season and no episode clue;
/// otherwise defaults to all releases.
pub fn query_kind(query: &str) -> KindFilter {
    if query_season(query).is_some()
        && !has_episode_marker(query)
        && !has_loose_episode(parsed_title(query))
    {
        KindFilter::Packs
    } else {
        KindFilter::All
    }
}
