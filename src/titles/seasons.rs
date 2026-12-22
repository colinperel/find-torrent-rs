use std::collections::BTreeSet;

use fancy_regex::Captures;

use super::{EPISODE_PATTERN, decimal, parsed_title, pattern, title_tokens};

pattern!(pub(super) SEASON_BARE: fancy_regex = r"(?i)(?<![\pL\pN_])S(\d{1,2})(?![\pL\pN_])");
macro_rules! season_item {
    ($span:literal, $prefix:literal, $number:literal) => {
        concat!(
            r"[\s._]*(?:(?:(?:,|&|and)[\s._]*)+|",
            $span,
            r"|(?:seasons?[ ._-]*|S))[\s._]*",
            $prefix,
            r"?",
            $number,
            r"(?![\pL\pN_])"
        )
    };
}
pattern!(SEASON_CHAIN_ITEM: fancy_regex = concat!(r"(?i)", season_item!(
    r"(?P<span>[-–]|to|through|thru)", r"(?P<prefix>seasons?[ ._-]*|S)", r"(?P<number>\d{1,2})"
)));
pattern!(pub(super) SEASON_CHAIN: fancy_regex = concat!(
    r"(?i)\b(?:seasons?[ ._-]*|S)(?P<first>\d{1,2})(?![\pL\pN_])(?P<chain>(?:",
    season_item!(r"(?:[-–]|to|through|thru)", r"(?:seasons?[ ._-]*|S)", r"\d{1,2}"), r")*)"
));
// Read from the number itself: `5.1` is a layout, but `13.5.1`, `3.5.1` and
// `3.6CH` are a season before one. `3.1.0` is a season before mono.
pattern!(SEASON_AUDIO: fancy_regex = r"(?i)\A[1-9]\.(?!1\.0(?:ch)?(?![\pL\pN_]))[01](?:ch)?(?![\pL\pN_])");

/// One season expression, read in the context of its whole title.
pub(super) struct SeasonChain {
    marked: BTreeSet<u32>,
    ranges: Vec<(u32, u32)>,
    /// End of the last accepted season, before any audio layout.
    pub(super) end: usize,
}

impl SeasonChain {
    /// `found` must be a [`SEASON_CHAIN`] match in `probe`, not in a slice:
    /// only the text after the match separates `11 - 5` from `11 - 5.1`.
    pub(super) fn read(probe: &str, found: &Captures<'_>) -> Option<Self> {
        let first = found.name("first")?;
        let chain = found.name("chain")?;
        let mut previous = decimal(first.as_str())?;
        let mut read = Self {
            marked: BTreeSet::from([previous]),
            ranges: Vec::new(),
            end: first.end(),
        };
        for item in SEASON_CHAIN_ITEM
            .captures_iter(chain.as_str())
            .map_while(Result::ok)
        {
            let number = item.name("number")?;
            let (start, end) = (chain.start() + number.start(), chain.start() + number.end());
            // The channel fraction lives beyond the chain. A prefixed
            // endpoint is still a season even when followed by audio.
            if item.name("prefix").is_none()
                && SEASON_AUDIO.is_match(&probe[start..]).unwrap_or(true)
            {
                break;
            }
            let number = decimal(number.as_str())?;
            if item.name("span").is_some() {
                read.ranges
                    .push((previous.min(number), previous.max(number)));
            }
            read.marked.insert(number);
            read.end = end;
            previous = number;
        }
        Some(read)
    }

    /// Every covered season, with inclusive ranges filled in.
    pub(super) fn expanded(&self) -> BTreeSet<u32> {
        let mut seasons = self.marked.clone();
        seasons.extend(self.ranges.iter().flat_map(|&(low, high)| low..=high));
        seasons
    }
}

/// Returns explicitly named seasons and inclusive `(low, high)` ranges.
/// The set includes named endpoints but does not expand ranges. Unlabelled
/// releases yield an empty set and list.
pub fn season_markers(title: &str) -> (BTreeSet<u32>, Vec<(u32, u32)>) {
    // Underscores separate tokens in release names, even at a word boundary.
    let probe = parsed_title(title).replace('_', " ");
    let mut marked = BTreeSet::new();
    let mut ranges = Vec::new();
    for found in SEASON_CHAIN.captures_iter(&probe).map_while(Result::ok) {
        if let Some(chain) = SeasonChain::read(&probe, &found) {
            marked.extend(chain.marked);
            ranges.extend(chain.ranges);
        }
    }
    marked.extend(
        EPISODE_PATTERN
            .captures_iter(&probe)
            .map_while(Result::ok)
            .filter_map(|m| decimal(&m["season"])),
    );
    marked.extend(
        SEASON_BARE
            .captures_iter(&probe)
            .map_while(Result::ok)
            .filter_map(|m| decimal(&m[1])),
    );
    (marked, ranges)
}

/// Returns the query's sole explicit season, if it names exactly one season
/// and no range. An episode marker can supply that season.
pub fn query_season(query: &str) -> Option<u32> {
    let (marked, ranges) = season_markers(query);
    (marked.len() == 1 && ranges.is_empty())
        .then(|| marked.first().copied())
        .flatten()
}

/// Returns the name text before the first season or episode marker, with
/// underscores read as spaces and outer space/dot/dash separators trimmed.
/// Returns `None` without both a marker and a tokenizable name.
pub fn query_show(query: &str) -> Option<String> {
    let probe = parsed_title(query).replace('_', " ");
    let start = [
        EPISODE_PATTERN.find(&probe).ok()?.map(|m| m.start()),
        SEASON_CHAIN.find(&probe).ok()?.map(|m| m.start()),
        SEASON_BARE.find(&probe).ok()?.map(|m| m.start()),
    ]
    .into_iter()
    .flatten()
    .min()?;
    let name = probe[..start].trim_matches([' ', '.', '_', '-']);
    (!title_tokens(name).is_empty()).then(|| name.to_owned())
}

/// Keeps releases with no season evidence, an explicit match, or a range
/// covering the requested season. Rejects only known nonmatches.
pub fn keeps_season(title: &str, season: u32) -> bool {
    SeasonEvidence::parse(title).keeps(season)
}

#[derive(Debug)]
pub(crate) struct SeasonEvidence {
    marked: BTreeSet<u32>,
    ranges: Vec<(u32, u32)>,
}

impl SeasonEvidence {
    pub(crate) fn parse(title: &str) -> Self {
        let (marked, ranges) = season_markers(title);
        Self { marked, ranges }
    }

    pub(crate) fn keeps(&self, season: u32) -> bool {
        self.marked.contains(&season)
            || self
                .ranges
                .iter()
                .any(|&(low, high)| (low..=high).contains(&season))
            || (self.marked.is_empty() && self.ranges.is_empty())
    }
}
