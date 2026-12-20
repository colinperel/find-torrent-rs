//! Validated domain records and shared option parsers.
mod grab_plan;
mod identity;
mod settings;

pub use crate::magnitude::Magnitude;
use crate::python::{DECIMAL_PRECISION, python_int_text, python_repr, python_strip};
use crate::titles::casefold;
pub use grab_plan::{GrabPlan, GrabSummary, plan_grabs};
pub use identity::ContentKey;
pub(crate) use identity::magnet_hashes;
use regex::Regex;
use serde_json::Value;
pub use settings::{
    ConfigDefaults, DEFAULT_MIN_SEEDERS, DEFAULT_PROWLARR_URL, DEFAULT_SEARCH_LIMIT,
    DEFAULT_TVMAZE_URL, Settings,
};
use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;
use time::UtcDateTime;

pub const RESOLUTIONS: [&str; 4] = ["2160p", "1080p", "720p", "SD"];

macro_rules! options {
    ($name:ident { $($v:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
        pub enum $name { $($v),+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$v),+];
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$v => $s),+ }
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.as_str()) }
        }
        impl FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let key = option_key(s);
                Self::ALL.iter().copied().find(|v| v.as_str() == key)
                    .ok_or_else(|| format!("must be one of: {}", [$($s),+].join(", ")))
            }
        }
    };
}
options!(ReleaseProtocol { Torrent=>"torrent", Usenet=>"usenet", Unknown=>"unknown" });
options!(ProtocolFilter { Torrent=>"torrent", Usenet=>"usenet", Any=>"any" });
options!(SortOrder { Quality=>"quality", Seeders=>"seeders", Newest=>"newest", Oldest=>"oldest", Largest=>"largest", Smallest=>"smallest", Title=>"title", Indexer=>"indexer", Prowlarr=>"prowlarr" });

impl ProtocolFilter {
    pub fn matches(self, protocol: ReleaseProtocol) -> bool {
        self == Self::Any || self.as_str() == protocol.as_str()
    }
}
pub fn default_sort_order(protocol: ProtocolFilter, browse: bool) -> SortOrder {
    match (protocol, browse) {
        (ProtocolFilter::Torrent, false) => SortOrder::Quality,
        (ProtocolFilter::Any | ProtocolFilter::Torrent, true) => SortOrder::Seeders,
        _ => SortOrder::Newest,
    }
}
/// An option name as Python compares it: stripped, then fully casefolded.
fn option_key(s: &str) -> String {
    casefold(python_strip(s))
}
pub fn parse_resolution(value: &str) -> Result<BTreeSet<String>, String> {
    value
        .split(',')
        .map(|s| {
            let key = option_key(s);
            RESOLUTIONS
                .iter()
                .find(|r| casefold(r) == key)
                .map(|s| s.to_string())
                .ok_or_else(|| {
                    "resolution must be a comma-separated set of 2160p,1080p,720p,SD".into()
                })
        })
        .collect()
}
fn magnitude_argument(value: &str, positive: bool) -> Result<Magnitude, String> {
    let digits = python_int_text(value).ok_or("must be an integer")?;
    if positive && (digits == "0" || digits.starts_with('-')) {
        return Err("must be 1 or greater".into());
    }
    if digits.starts_with('-') {
        return Err("cannot be negative".into());
    }
    Magnitude::from_ascii(&digits).ok_or_else(|| "must be an integer".into())
}

pub fn nonnegative_int(value: &str) -> Result<Magnitude, String> {
    magnitude_argument(value, false)
}
pub fn positive_int(value: &str) -> Result<Magnitude, String> {
    magnitude_argument(value, true)
}

/// How to report an invalid option token. Interactive drafts can contain
/// pasted credentials or URLs: escaping a token doesn't make it safe to echo.
#[derive(Clone, Copy)]
pub(crate) enum InvalidToken {
    Quote,
    #[cfg(feature = "terminal")]
    Redact,
}

impl InvalidToken {
    fn label(self, token: &str) -> String {
        match self {
            Self::Quote => python_repr(token),
            #[cfg(feature = "terminal")]
            Self::Redact => "'<redacted>'".into(),
        }
    }
}

pub fn size_to_bytes(s: &str) -> Result<Magnitude, String> {
    size_to_bytes_with(s, InvalidToken::Quote)
}

pub(crate) fn size_to_bytes_with(s: &str, invalid: InvalidToken) -> Result<Magnitude, String> {
    // ASCII classes, matched after Python's strip and casefold.
    static SIZE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A([0-9]+)(?:\.([0-9]+))?[\t\n\x0B\x0C\r ]*([a-z]*)\z")
            .expect("static size pattern")
    });
    let folded = option_key(s);
    let parts = SIZE
        .captures(&folded)
        .ok_or("must be a number with an optional unit, for example '10', '700M', or '4.5GB'")?;
    let fraction = parts.get(2).map_or("", |m| m.as_str());
    let unit: u64 = match &parts[3] {
        "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "" | "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        unit => {
            return Err(format!(
                "unknown size unit {}; use one of: b, g, gb, gib, k, kb, kib, m, mb, mib, t, tb, tib",
                invalid.label(unit)
            ));
        }
    };
    decimal_size(&parts[1], fraction, unit)
}

/// `Decimal(number) * unit` rounded half-even to Python's default 28
/// significant digits, then the ceiling in bytes.
fn decimal_size(integer: &str, fraction: &str, unit: u64) -> Result<Magnitude, String> {
    fn increment(digits: &mut Vec<u8>) {
        let nines = digits.iter().take_while(|&&d| d == 9).count();
        digits[..nines].fill(0);
        match digits.get_mut(nines) {
            Some(d) => *d += 1,
            None => digits.push(1),
        }
    }

    // The exact product's coefficient, least significant digit first.
    let mut digits = Vec::new();
    let mut carry = 0;
    for b in integer.bytes().chain(fraction.bytes()).rev() {
        let n = u64::from(b - b'0') * unit + carry;
        digits.push((n % 10) as u8);
        carry = n / 10;
    }
    while carry > 0 {
        digits.push((carry % 10) as u8);
        carry /= 10;
    }
    while digits.last() == Some(&0) {
        digits.pop();
    }
    let mut dropped = 0;
    if digits.len() > DECIMAL_PRECISION {
        dropped = digits.len() - DECIMAL_PRECISION;
        let half = digits[dropped - 1];
        let sticky = digits[..dropped - 1].iter().any(|&d| d != 0);
        let round_up = half > 5 || (half == 5 && (sticky || digits[dropped] % 2 == 1));
        digits.drain(..dropped);
        if round_up {
            increment(&mut digits);
        }
    }
    // Split the rounded value at the decimal point.
    let point = fraction.len().saturating_sub(dropped);
    let zeros = dropped.saturating_sub(fraction.len());
    let whole = digits.get(point..).unwrap_or_default();
    let partial = digits.iter().take(point).any(|&d| d != 0);
    if whole.iter().all(|&d| d == 0) {
        return Err("must be a positive size of at least one byte".into());
    }
    // Apply the ceiling to the remaining integral coefficient before expanding
    // the common trailing zeros (any fractional part means there are none).
    digits.drain(..point);
    if partial {
        increment(&mut digits);
    }
    let decimal: String = digits
        .into_iter()
        .rev()
        .map(|digit| char::from(b'0' + digit))
        .chain(std::iter::repeat_n('0', zeros))
        .collect();
    Magnitude::from_ascii(&decimal).ok_or_else(|| "invalid size".into())
}

pub fn split_nonempty_csv<'a>(s: &'a str, label: &str) -> Result<Vec<&'a str>, String> {
    let parts: Vec<_> = s.split(',').map(python_strip).collect();
    if parts.contains(&"") {
        Err(format!("{label} contains an empty item"))
    } else {
        Ok(parts)
    }
}

/// Canonical top-level Newznab category definition shared by parsing and display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedCategory {
    pub id: u64,
    pub alias: &'static str,
    pub label: &'static str,
    pub extra_aliases: &'static [&'static str],
}

impl NamedCategory {
    fn matches_alias(&self, folded: &str) -> bool {
        self.alias == folded || self.extra_aliases.contains(&folded)
    }

    fn all_aliases(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.alias).chain(self.extra_aliases.iter().copied())
    }
}

/// Known top-level Newznab categories in picker display order.
pub const NAMED_CATEGORIES: &[NamedCategory] = &[
    NamedCategory {
        id: 2000,
        alias: "movies",
        label: "Movies",
        extra_aliases: &["movie"],
    },
    NamedCategory {
        id: 5000,
        alias: "tv",
        label: "TV",
        extra_aliases: &[],
    },
    NamedCategory {
        id: 3000,
        alias: "music",
        label: "Music",
        extra_aliases: &["audio"],
    },
    NamedCategory {
        id: 4000,
        alias: "apps",
        label: "Apps",
        extra_aliases: &["pc", "software"],
    },
    NamedCategory {
        id: 1000,
        alias: "games",
        label: "Games",
        extra_aliases: &["console"],
    },
    NamedCategory {
        id: 7000,
        alias: "books",
        label: "Books",
        extra_aliases: &["book"],
    },
    NamedCategory {
        id: 8000,
        alias: "other",
        label: "Other",
        extra_aliases: &[],
    },
    NamedCategory {
        id: 6000,
        alias: "xxx",
        label: "XXX",
        extra_aliases: &[],
    },
];

/// Human-readable label for a category ID: `"Movies (2000)"` for known
/// top-level categories, or `"cat <id>"` for custom/subcategory IDs.
pub fn category_label(id: &Magnitude) -> String {
    category_name(id).map_or_else(|| format!("cat {id}"), |name| format!("{name} ({id})"))
}

pub(crate) fn category_name(id: &Magnitude) -> Option<&'static str> {
    NAMED_CATEGORIES
        .iter()
        .find(|category| id == &Magnitude::from(category.id))
        .map(|c| c.label)
}

/// Comma-separated human-readable labels for a slice of category IDs.
pub fn categories_label(ids: &[Magnitude]) -> String {
    ids.iter()
        .map(category_label)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn category_ids(s: &str) -> Result<Vec<Magnitude>, String> {
    category_ids_with(s, InvalidToken::Quote)
}

pub(crate) fn category_ids_with(s: &str, invalid: InvalidToken) -> Result<Vec<Magnitude>, String> {
    let mut result = Vec::new();
    for part in split_nonempty_csv(s, "category list")? {
        let folded = casefold(part);
        let id = if let Some(category) = NAMED_CATEGORIES
            .iter()
            .find(|category| category.matches_alias(&folded))
        {
            category.id.into()
        } else {
            match nonnegative_int(part) {
                Ok(id) => id,
                Err(error) if error == "cannot be negative" => {
                    return Err("category ids cannot be negative".into());
                }
                Err(_) => {
                    let mut aliases: Vec<&str> = NAMED_CATEGORIES
                        .iter()
                        .flat_map(NamedCategory::all_aliases)
                        .collect();
                    aliases.sort_unstable();
                    return Err(format!(
                        "{} is neither an integer category id nor one of: {}",
                        invalid.label(part),
                        aliases.join(", ")
                    ));
                }
            }
        };
        if !result.contains(&id) {
            result.push(id)
        }
    }
    Ok(result)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Release {
    pub title: String,
    pub indexer: String,
    pub protocol: ReleaseProtocol,
    pub seeders: Option<Magnitude>,
    pub size_bytes: Option<Magnitude>,
    pub published: Option<UtcDateTime>,
    pub info_hash: Option<String>,
    pub guid: Option<String>,
    pub indexer_id: Option<Magnitude>,
    pub leechers: Option<Magnitude>,
    pub files: Option<Magnitude>,
    pub category: Option<String>,
    pub magnet_url: Option<String>,
    pub download_url: Option<String>,
    pub info_url: Option<String>,
}

// Opaque links and GUIDs may contain tracker credentials.
impl fmt::Debug for Release {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Release")
            .field("title", &self.title)
            .field("indexer", &self.indexer)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexerRef {
    pub indexer_id: Magnitude,
    pub name: String,
    pub enabled: bool,
}
#[derive(Debug)]
pub struct ParsedRows<T> {
    pub rows: Vec<T>,
    pub skipped: usize,
}

pub(crate) fn wire_text(v: &Value) -> Option<&str> {
    v.as_str().map(python_strip).filter(|s| !s.is_empty())
}

pub fn invalid_rows_note(kind: &str, count: usize) -> String {
    format!(
        "skipped {count} invalid {kind} row{}",
        if count == 1 { "" } else { "s" }
    )
}
