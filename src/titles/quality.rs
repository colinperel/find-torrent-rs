use std::{collections::BTreeMap, sync::LazyLock};

use fancy_regex::{Captures, Regex};

use super::{has_episode_marker, parsed_title, pattern, title_pattern};

macro_rules! screener_anchor {
    () => {
        r"(?:\b(?:19|20)\d{2}\b|\b(?:\d{3,4}p|1080[iİı]|4k|uhd)\b)"
    };
}
macro_rules! container_ext {
    () => {
        r"mkv|mp4|av[iİı]|m4v|wmv|mpg|mpeg|ts|[iİı]so|vob|m2ts"
    };
}
macro_rules! release_word {
    () => {
        concat!(
            r"(?:(?:19|20)\d{2}|\d{3,4}p|1080[iİı]|4k|uhd",
            r"|web-?dl|web-?r[iİı]p|web|blu-?ray|bd-?r[iİı]p|br-?r[iİı]p|hdtv|(?:bd)?remux",
            r"|dvd(?:r[iİı]p)?|x26[45]|h\.?26[45]|hevc|xv[iİı]d|avc|av1",
            r"|hdr10(?:plus)?|hdr|dolby|v[iİı]s[iİı]on|dov[iİı]|dv",
            r"|atmos|true-?hd|dts[a-zİı0-9]*|ddp[a-zİı0-9]*|dd[25]|dd|e-?ac-?3|ac-?3|aac[a-zİı0-9]*",
            r"|scr|tc|r5|cam|ts|screener|telec[iİı]ne)"
        )
    };
}
macro_rules! junk_brackets {
    () => {
        concat!(
            r"\s*\[(?![^\]]*?\b(?:",
            release_word!(),
            r")\b)[^\]]*\]",
            r"|\s*\((?![^)]*?\b(?:",
            release_word!(),
            r")\b)[^)]*\)"
        )
    };
}
// A release group can be followed by uploader junk, but not any quality
// tag. Keep the extension and dotted-word branches disjoint to avoid
// exponentially many partitions of e.g. repeated ".mkv".
macro_rules! group_tail {
    () => {
        concat!(
            r"(?:\.(?:",
            container_ext!(),
            r")\b",
            r"|\.(?!(?:",
            container_ext!(),
            r"|",
            release_word!(),
            r")\b)[A-Za-zİı0-9]+",
            r"|",
            junk_brackets!(),
            r"|-(?!(?:",
            release_word!(),
            r")\b)[A-Za-zİı0-9]+",
            r"|\s+(?!(?:",
            release_word!(),
            r")\b)[A-Za-zİı0-9]+)*\s*\z"
        )
    };
}
// Consume a layout as one token (including component or track numbers).
// Possessive repetition avoids backtracking over an untrusted digit run.
macro_rules! layouts {
    () => {
        r"(?:[1-7][ .][01]|[1-8](?=ch))(?:ch)?(?![\pL\pN_])(?:[ .]\d(?:ch)?(?![\pL\pN_]))*+"
    };
}
macro_rules! channels {
    () => {
        concat!(r"(?:[ .]?", layouts!(), r")?")
    };
}
macro_rules! bare_channels {
    ($layout:literal) => {
        concat!(
            screener_anchor!(),
            r".*(?<!\d)(?<!\d\.)(?P<tag>",
            $layout,
            r"(?!\.?\d)(?:ch(?![\pL\pN_]))?)"
        )
    };
}
macro_rules! dolby_vision {
    () => {
        r"\b(?:dv|d v|d\.v(?!\.[a-zİı](?!\d))|dov[iİı]|dolby[ ._-]?v[iİı]s[iİı]on)\b"
    };
}

/// A matching pattern and the canonical label it supplies.
pub type QualityRule = (Regex, &'static str);
/// One canonical label per recognized role; absent roles have no evidence.
pub type QualityLabels = BTreeMap<&'static str, &'static str>;
/// Role names in display order, parallel to [`QUALITY_GROUPS`]. Use this
/// order rather than the map's key order when rendering [`QualityLabels`].
pub const QUALITY_ROLES: [&str; 6] = ["resolution", "source", "dv", "hdr", "codec", "audio"];

/// The first matching rule per group supplies the quality label. The spans
/// API also returns matches from lower-priority rules in the same group.
pub static QUALITY_GROUPS: LazyLock<[Vec<QualityRule>; 6]> =
    LazyLock::new(|| quality_groups(title_pattern));

// On ASCII text native word boundaries agree with Python. Avoid the Unicode
// lookarounds at every character, especially when fitting shortened titles.
fn groups_for(text: &str) -> &'static [Vec<QualityRule>; 6] {
    static ASCII: LazyLock<[Vec<QualityRule>; 6]> =
        LazyLock::new(|| quality_groups(super::title_classes));
    if text.is_ascii() {
        &ASCII
    } else {
        &QUALITY_GROUPS
    }
}

fn quality_groups(expand: fn(&str) -> String) -> [Vec<QualityRule>; 6] {
    let rules = |source: &[(&str, &'static str)]| -> Vec<QualityRule> {
        source
            .iter()
            .map(|&(pattern, label)| {
                (
                    Regex::new(&expand(&format!("(?i){pattern}")))
                        .unwrap_or_else(|err| panic!("invalid quality rule for {label}: {err}")),
                    label,
                )
            })
            .collect()
    };
    [
        // Explicit resolution beats 4K/UHD when both appear.
        rules(&[
            (r"\b2160p\b", "2160p"),
            (r"\b1080[piİı]\b", "1080p"),
            (r"\b720p\b", "720p"),
            (r"\b(?:576p|480p)\b", "SD"),
            (r"\b(?:4k|uhd)\b", "2160p"),
        ]),
        rules(&[
            (
                r"\b(?:hd-?ts|hd-?tc|telesync|hd-?cam|cam-?r[iİı]p)\b",
                "CAM/TS",
            ),
            (
                concat!(screener_anchor!(), r".*\b(?P<tag>(?-i:CAM))\b"),
                "CAM/TS",
            ),
            // Bare TS needs context. Final .TS with only bracket junk is a
            // container, while -TS can be a group. Directly after the year
            // or resolution, both spellings are always a telesync tag.
            (
                concat!(
                    screener_anchor!(),
                    r"(?:[-.](?P<tag>(?-i:TS))\b",
                    r"|.*(?:(?<![-.])(?<!mpeg2 )(?<!mpeg-2 )(?<!mpeg )\b(?P<tag2>(?-i:TS))\b",
                    r"|(?<!mpeg2)(?<!mpeg-2)(?<!mpeg)",
                    r"(?:\.(?P<tag3>(?-i:TS))\b(?!(?:",
                    junk_brackets!(),
                    r")*\s*\z)",
                    r"|-(?P<tag4>(?-i:TS))\b(?!",
                    group_tail!(),
                    r"))",
                    r"|(?:\b(?:(?:19|20)\d{2}|\d{3,4}p|1080[iİı]|4k|uhd)[-.](?P<tag5>(?-i:TS))\b)))"
                ),
                "CAM/TS",
            ),
            (r"\bdvd-?scr\b", "CAM/TS"),
            (
                concat!(screener_anchor!(), r".*\b(?P<tag>screener|telec[iİı]ne)\b"),
                "CAM/TS",
            ),
            (
                concat!(
                    screener_anchor!(),
                    r".*(?:(?<!-)\b(?P<tag>(?-i:SCR|TC|R5))\b",
                    r"|-(?P<tag2>(?-i:SCR|TC|R5))\b(?!",
                    group_tail!(),
                    r"))"
                ),
                "CAM/TS",
            ),
            (r"\b(?:bd|uhd)?remux\b", "REMUX"),
            (
                r"\b(?:blu-?ray|bd(?:-?r[iİı]p|mux)?|br-?r[iİı]p|uhdbdr[iİı]p)\b",
                "BluRay",
            ),
            (r"\bweb-?dl\b", "WEB-DL"),
            (r"\bweb[ .-]?r[iİı]p\b", "WEBRip"),
            (r"\bweb(?:mux)?\b(?:[ .]dl\b)?", "WEB"),
            (r"\bhdtv\b", "HDTV"),
            (r"\bdvd(?:r[iİı]p)?\b", "DVD"),
        ]),
        rules(&[
            // Profile 5 is its own label; the token after DV is independent
            // of the DV span, and a year cannot connect them.
            (
                concat!(
                    dolby_vision!(),
                    r"(?:[. _-](?!\b(?:19|20)\d{2}\b)[\pL\pN_]+){0,3}",
                    r"[. _-](?P<tag>p5|prof[iİı]le[. _-]?5)\b"
                ),
                "DV P5",
            ),
            (dolby_vision!(), "DV"),
        ]),
        rules(&[
            (r"\bhdr10(?:\+|plus|[ .]plus\b)", "HDR10+"),
            (r"\bhdr(?:10)?\b", "HDR"),
        ]),
        rules(&[
            (r"\b(?:x265|h[. ]?265|hevc)\b", "HEVC"),
            (r"\b(?:x264|h[. ]?264|avc)\b", "H.264"),
            (r"\bav1\b", "AV1"),
            (r"\bxv[iİı]d\b", "XviD"),
            (r"\b(?:vvc|h[. ]?266)\b", "VVC"),
        ]),
        rules(&[
            (concat!(r"\batmos\b", channels!()), "Atmos"),
            (concat!(r"\btrue-?hd\b", channels!()), "TrueHD"),
            (
                concat!(
                    r"\bdts(?:-?hd(?:[ .-]?ma)?\b|-?x\b|-?es\b|[a-zİı]*)",
                    channels!()
                ),
                "DTS",
            ),
            (concat!(r"\b(?:ddp|dd\+|e[ -]?ac-?3)", channels!()), "DD+"),
            (
                concat!(
                    r"\b(?:dd(?:(?=[25])(?:",
                    layouts!(),
                    r"|[25])|[ .](?=[25])",
                    layouts!(),
                    r")|ac-?3)",
                    channels!()
                ),
                "DD",
            ),
            (concat!(r"\baac", channels!()), "AAC"),
            // [Anime-FLAC] is a group; [FLAC] is an audio tag.
            (
                concat!(r"(?<!-)\bflac(?=\b|", layouts!(), r")", channels!()),
                "FLAC",
            ),
            (
                concat!(r"\bopus(?=\b|", layouts!(), r")", channels!()),
                "Opus",
            ),
            (bare_channels!(r"7\.1"), "7.1"),
            (bare_channels!(r"5\.1"), "5.1"),
            (bare_channels!(r"2\.0"), "2.0"),
        ]),
    ]
}

/// Byte offsets into the original title (not Unicode scalar indices).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct QualityToken {
    /// First byte of the recognized token, inclusive.
    pub start: usize,
    /// Byte immediately after the recognized token, exclusive.
    pub end: usize,
    /// Matching domain, one of [`QUALITY_ROLES`].
    pub role: &'static str,
    /// Canonical quality name, not the token's original spelling.
    pub label: &'static str,
}

fn token_span(found: &Captures<'_>) -> Option<(usize, usize)> {
    // Contextual rules consume text that they only read; named tag groups
    // identify the token itself. Only one tag group participates per match.
    ["tag", "tag2", "tag3", "tag4", "tag5"]
        .into_iter()
        .find_map(|name| found.name(name))
        .or_else(|| found.get(0))
        .map(|m| (m.start(), m.end()))
}

/// Returns every recognized quality span in byte order, including overlaps
/// and lower-priority matches. Context read by a rule is not part of its token.
pub fn quality_tokens(title: &str) -> Vec<QualityToken> {
    QualitySpans::parse(title).tokens
}

/// A contextual rule may start earlier than its token: e.g. a bare CAM
/// needs a preceding resolution or year. Preserve both offsets for elision.
#[derive(Debug)]
pub(crate) struct QualitySpans {
    pub(crate) tokens: Vec<QualityToken>,
    #[cfg(feature = "terminal")]
    pub(crate) first_match: Option<usize>,
}

impl QualitySpans {
    pub(crate) fn parse(title: &str) -> Self {
        let normalized = parsed_title(title).replace('_', " ");
        let mut tokens = Vec::new();
        #[cfg(feature = "terminal")]
        let mut first_match = None;
        for (role, group) in QUALITY_ROLES.into_iter().zip(groups_for(&normalized)) {
            for (pattern, label) in group {
                for found in pattern.captures_iter(&normalized).map_while(Result::ok) {
                    #[cfg(feature = "terminal")]
                    if let Some(whole) = found.get(0) {
                        first_match = Some(
                            first_match.map_or(whole.start(), |at: usize| at.min(whole.start())),
                        );
                    }
                    if let Some((start, end)) =
                        token_span(&found).filter(|(start, end)| end > start)
                    {
                        tokens.push(QualityToken {
                            start,
                            end,
                            role,
                            label,
                        });
                    }
                }
            }
        }
        tokens.sort_unstable();
        Self {
            tokens,
            #[cfg(feature = "terminal")]
            first_match,
        }
    }
}

pattern!(RELEASE_WORD_PATTERN: regex = r"[(\[{]*(?:[^\s._\-\u2026()\[\]{}]+[)\]}]*|[)\]}]+)|[(\[{]+");
pattern!(NUMBER_RUN: fancy_regex = r"(?<![\pL\pN_])\d{1,2}(?:[ .]\d{1,2}(?=(?:ch)?(?![\pL\pN_])))+(?:ch(?![\pL\pN_]))?");

/// Logical token spans as ordered `(start, end)` byte offsets into the raw
/// title, with exclusive ends. Separators split words except within a shared
/// quality tag or short number run, which remain intact.
pub fn release_token_spans(title: &str) -> Vec<(usize, usize)> {
    spans_from_tokens(title, &quality_tokens(title))
}

pub(crate) fn spans_from_tokens(title: &str, tokens: &[QualityToken]) -> Vec<(usize, usize)> {
    let normalized = parsed_title(title).replace('_', " ");
    let mut whole: Vec<_> = tokens.iter().map(|tag| (tag.start, tag.end)).collect();
    let mut masked = normalized.clone().into_bytes();
    for &(start, end) in &whole {
        masked[start..end].fill(0);
    }
    // Match endpoints are UTF-8 boundaries. Replacing full characters by
    // NUL preserves offsets without introducing invalid UTF-8.
    let masked = String::from_utf8(masked).expect("masking whole UTF-8 characters");
    whole.extend(
        NUMBER_RUN
            .find_iter(&masked)
            .map_while(Result::ok)
            .map(|m| (m.start(), m.end())),
    );
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for word in RELEASE_WORD_PATTERN.find_iter(&normalized) {
        if let Some(last) = spans.last_mut()
            && whole
                .iter()
                .any(|&(left, right)| left < word.start() && word.start() < right)
        {
            last.1 = word.end();
        } else {
            spans.push((word.start(), word.end()));
        }
    }
    spans
}

fn quality_label(probe: &str, rules: &[QualityRule]) -> Option<&'static str> {
    rules
        .iter()
        .find(|(pattern, _)| pattern.is_match(probe).unwrap_or(false))
        .map(|(_, label)| *label)
}

/// Returns only the first matching label in precedence order for each role.
pub fn quality_labels(title: &str) -> QualityLabels {
    let normalized = parsed_title(title).replace('_', " ");
    QUALITY_ROLES
        .into_iter()
        .zip(groups_for(&normalized))
        .filter_map(|(role, group)| quality_label(&normalized, group).map(|label| (role, label)))
        .collect()
}

/// Resolution ranking by canonical label, higher is better (unknown: 0).
pub static RESOLUTION_RANK: LazyLock<BTreeMap<&str, u8>> =
    LazyLock::new(|| BTreeMap::from([("2160p", 4), ("1080p", 3), ("720p", 2), ("SD", 1)]));
/// Source ranking by canonical label (unknown: 0); CAM/TS is handled separately.
pub static SOURCE_RANK: LazyLock<BTreeMap<&str, u8>> = LazyLock::new(|| {
    BTreeMap::from([
        ("REMUX", 7),
        ("BluRay", 6),
        ("WEB-DL", 5),
        ("WEBRip", 4),
        ("WEB", 3),
        ("HDTV", 2),
        ("DVD", 1),
    ])
});
/// Video codec ranking by canonical label (unknown or unranked: 1).
pub static CODEC_RANK: LazyLock<BTreeMap<&str, u8>> =
    LazyLock::new(|| BTreeMap::from([("AV1", 3), ("HEVC", 3), ("H.264", 2), ("XviD", 0)]));
/// Audio ranking by canonical label (unknown or unranked: 0).
pub static AUDIO_RANK: LazyLock<BTreeMap<&str, u8>> = LazyLock::new(|| {
    BTreeMap::from([
        ("Atmos", 5),
        ("TrueHD", 4),
        ("DTS", 3),
        ("DD+", 2),
        ("DD", 1),
        ("AAC", 1),
    ])
});

/// Ranks DV plus HDR, HDR, DV, no tag, then DV profile 5 (lowest even with HDR).
pub fn hdr_rank(labels: &QualityLabels) -> u8 {
    let dv = labels.get("dv").copied();
    let hdr = matches!(labels.get("hdr").copied(), Some("HDR" | "HDR10+"));
    match (dv, hdr) {
        (Some("DV P5"), _) => 0,
        (Some("DV"), true) => 4,
        (_, true) => 3,
        (Some("DV"), false) => 2,
        _ => 1,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranking {
    pub prefer_english: bool,
    pub penalize_yts: bool,
    pub resolution_order: Vec<&'static str>,
    pub codec_order: Vec<&'static str>,
    pub movie_min_1080p: crate::models::Magnitude,
    pub movie_min_2160p: crate::models::Magnitude,
}

impl Default for Ranking {
    fn default() -> Self {
        Self {
            prefer_english: true,
            penalize_yts: true,
            resolution_order: vec![],
            codec_order: vec![],
            movie_min_1080p: (2u64 << 30).into(),
            movie_min_2160p: (8u64 << 30).into(),
        }
    }
}

impl Ranking {
    pub(crate) fn below_movie_floor(
        &self,
        resolution: &str,
        size: Option<&crate::models::Magnitude>,
    ) -> bool {
        let Some(size) = size else { return false };
        match resolution {
            "2160p" => size < &self.movie_min_2160p,
            "1080p" => size < &self.movie_min_1080p,
            _ => false,
        }
    }
}

/// Flags a known byte size below 8 GiB for 2160p or 2 GiB for 1080p.
/// Missing sizes, other resolutions, and episode-shaped releases are exempt.
pub fn implausible_movie_size(title: &str, size: Option<&crate::models::Magnitude>) -> bool {
    let normalized = parsed_title(title).replace('_', " ");
    let resolution = quality_label(&normalized, &QUALITY_GROUPS[0]).unwrap_or("");
    Ranking::default().below_movie_floor(resolution, size) && !has_episode_marker(title)
}

pattern!(UPSCALE_PATTERN: fancy_regex = concat!(
    r"(?i)(?:", screener_anchor!(), r"|\bS\d{1,2}E\d{1,3}).*\b(?:a[iİı][ ._-]?)?upscaled?\b"
));

/// Detects an `Upscale`/`Upscaled` claim only after a year, resolution or
/// episode marker, not in the name before it.
pub fn upscaled(title: &str) -> bool {
    UPSCALE_PATTERN
        .is_match(&parsed_title(title).replace('_', " "))
        .unwrap_or(false)
}
