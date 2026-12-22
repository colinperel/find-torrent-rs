//! Release-title parsing for matching, filtering, ranking, and presentation.
//!
//! Parsers read at most [`TITLE_PARSE_CHARS`] Unicode scalar values unless
//! documented otherwise. Release names are evidence, not proof of contents.

mod encode_identity;
mod episodes;
mod kind;
mod languages;
mod quality;
mod seasons;
mod tokens;

pub(crate) use encode_identity::encode_from_tokens;
pub use encode_identity::{EncodeIdentity, MediaKind, duplicate_media_counts, encode_identity};
pub use episodes::{
    EPISODE_PATTERN, EPISODE_TRAILING_AMBIGUITY, EpisodeTarget, ReleaseEpisodes, episode_span,
    has_episode_marker, indexed_episodes, release_episodes,
};
pub use kind::{
    ComparablePack, Kind, KindFilter, SeasonKey, SeriesYears, keeps_kind, kind_marker,
    leading_kind_token, pack_seasons, query_kind, release_kind,
};
pub(crate) use kind::{comparable_pack, has_tv_evidence};
pub use languages::{LanguageEvidence, language_evidence, release_languages};
pub use quality::{
    AUDIO_RANK, CODEC_RANK, QUALITY_GROUPS, QUALITY_ROLES, QualityLabels, QualityRule,
    QualityToken, RESOLUTION_RANK, Ranking, SOURCE_RANK, hdr_rank, implausible_movie_size,
    quality_labels, quality_tokens, release_token_spans, upscaled,
};
#[cfg(feature = "terminal")]
pub(crate) use quality::{QualitySpans, spans_from_tokens};
pub(crate) use seasons::SeasonEvidence;
pub use seasons::{keeps_season, query_season, query_show, season_markers};
pub use tokens::{
    ARCHIVE_TOKENS, TITLE_PARSE_CHARS, archive_token, casefold, parsed_title, title_tokens,
};

/// A ranking hint, not an identity: a year can belong to a movie or a series.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TitleYear(String, u16);

impl TitleYear {
    /// Use the last year as in film identities, so `1917 (2019)` retains its title.
    fn split(value: &str) -> Option<(Self, &str)> {
        if parsed_title(value).len() != value.len() {
            return None;
        }
        let year = tokens::YEAR.find_iter(value).last()?.ok()?;
        let before = &value[..year.start()];
        let after = &value[year.end()..];
        let (title, suffix) = if let Some(title) = before.strip_suffix('(') {
            (title, after.strip_prefix(')')?)
        } else if let Some(title) = before.strip_suffix('[') {
            (title, after.strip_prefix(']')?)
        } else {
            (before, after)
        };
        let name = tokens::media_name(title);
        if !tokens::WORD_TOKEN.is_match(&name) {
            return None;
        }
        Some((Self(name, year.as_str().parse().ok()?), suffix))
    }

    #[cfg(any(feature = "terminal", test))]
    pub(crate) fn query(query: &str) -> Option<Self> {
        // A bare number may be part of the title (Blade Runner 2049).
        // Only a paired year consumes the closing delimiter in `split`.
        if !query.ends_with([')', ']']) {
            return None;
        }
        let (key, suffix) = Self::split(query)?;
        if !suffix.is_empty()
            || !season_markers(query).0.is_empty()
            || kind::has_loose_episode(query)
        {
            return None;
        }
        Some(key)
    }

    pub(crate) fn release(title: &str) -> Option<Self> {
        Self::split(title).map(|(key, _)| key)
    }
}

// In this static regex vocabulary, `\b` is outside character classes.
// Python word characters are letters, numbers and underscore. Rust's regex
// word class also includes combining marks/joiners and drops some numbers.
// Python whitespace includes four extra information separators. Its
// case-insensitive `i` also includes dotted/dotless I, explicit in rules.
fn title_classes(source: &str) -> String {
    // Rust's `(?i)` folds Unicode category classes too. Python's word
    // membership does not: U+0345, for example, folds to a letter but is
    // still a separator in the original title.
    [r"[\pL\pN]", r"[\pL\pN_]", r"[^\pL\pN]", r"[^\pL\pN_]"]
        .into_iter()
        .fold(
            source.replace(r"\s", r"[\p{White_Space}\x1c-\x1f]"),
            |source, class| source.replace(class, &format!("(?-i:{class})")),
        )
}

fn title_pattern(source: &str) -> String {
    title_classes(&source.replace(
        r"\b",
        r"(?:(?<![\pL\pN_])(?=[\pL\pN_])|(?<=[\pL\pN_])(?![\pL\pN_]))",
    ))
}

// Compile static patterns once. Fancy regex has a bounded backtracking budget.
macro_rules! pattern {
    ($(#[$attribute:meta])* $visibility:vis $name:ident: fancy_regex = $source:expr) => {
        $(#[$attribute])*
        $visibility static $name: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new(&super::title_pattern($source)).expect(stringify!($name)));
    };
    ($visibility:vis $name:ident: regex = $source:expr) => {
        $visibility static $name: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(&super::title_classes($source)).expect(stringify!($name)));
    };
}
use pattern;

use icu_properties::{CodePointMapData, props::NumericType};

fn is_decimal(c: char) -> bool {
    CodePointMapData::<NumericType>::new().get(c) == NumericType::Decimal
}

fn decimal(value: &str) -> Option<u32> {
    if value.is_empty() {
        return None;
    }
    value.chars().try_fold(0u32, |number, digit| {
        let digit = decimal_digit(digit)?;
        number.checked_mul(10)?.checked_add(digit)
    })
}

pub(crate) fn decimal_digit(digit: char) -> Option<u32> {
    if digit.is_ascii() {
        return digit.to_digit(10);
    }
    // Unicode decimal digits occur in contiguous runs of 0–9 in order.
    // Adjacent runs may share a single range in the ICU property map.
    use std::{ops::RangeInclusive, sync::LazyLock};
    static RANGES: LazyLock<Vec<RangeInclusive<u32>>> = LazyLock::new(|| {
        CodePointMapData::<NumericType>::new()
            .iter_ranges_for_value(NumericType::Decimal)
            .collect()
    });
    let digit = u32::from(digit);
    let index = RANGES.partition_point(|range| *range.end() < digit);
    let range = RANGES.get(index).filter(|range| range.contains(&digit))?;
    Some((digit - range.start()) % 10)
}
