//! Validated domain records and shared option parsers.
pub use crate::magnitude::Magnitude;
use crate::python::{DECIMAL_PRECISION, python_int_text, python_repr, python_strip};
use crate::titles::casefold;
use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use data_encoding::{BASE32_NOPAD, HEXLOWER};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;
use url::form_urlencoded;

pub const DEFAULT_MIN_SEEDERS: u64 = 5;
pub const DEFAULT_SEARCH_LIMIT: u64 = 400;
pub const DEFAULT_PROWLARR_URL: &str = "http://127.0.0.1:9696/";
pub const DEFAULT_TVMAZE_URL: &str = "https://api.tvmaze.com/";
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
    Redact,
}

impl InvalidToken {
    fn label(self, token: &str) -> String {
        match self {
            Self::Quote => python_repr(token),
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
    for category in NAMED_CATEGORIES {
        if id == &Magnitude::from(category.id) {
            return format!("{} ({})", category.label, category.id);
        }
    }
    format!("cat {id}")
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigDefaults {
    pub ranking: crate::titles::Ranking,
    pub min_seeders: Option<Magnitude>,
    pub max_size_bytes: Option<Magnitude>,
    pub resolution: Option<BTreeSet<String>>,
    pub protocol_filter: Option<ProtocolFilter>,
    pub sort_order: Option<SortOrder>,
    pub english_only: Option<bool>,
    pub hide_suspect: Option<bool>,
    pub hide_in_library: Option<bool>,
    pub season_only: Option<bool>,
    pub categories: Option<Vec<Magnitude>>,
}

#[derive(Clone)]
pub struct Settings {
    pub base_url: url::Url,
    pub api_key: String,
    pub movies_dir: Option<std::path::PathBuf>,
    pub movies_dir_explicit: bool,
    pub tv_dir: Option<std::path::PathBuf>,
    pub tv_dir_explicit: bool,
    pub media_dir: Option<std::path::PathBuf>,
    pub history: bool,
    pub history_path: Option<std::path::PathBuf>,
    pub tvmaze_url: Option<url::Url>,
    pub tvmaze_cache_path: Option<std::path::PathBuf>,
    pub defaults: ConfigDefaults,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Release {
    pub title: String,
    pub indexer: String,
    pub protocol: ReleaseProtocol,
    pub seeders: Option<Magnitude>,
    pub size_bytes: Option<Magnitude>,
    pub published: Option<DateTime<Utc>>,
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

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum ContentKey {
    Hash(String),
    Listing(ReleaseProtocol, Magnitude, String, String, BTreeSet<String>),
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
fn visible(v: &Value) -> Option<String> {
    wire_text(v)
        .filter(|s| {
            s.chars()
                .any(|c| crate::formatting::printable(c) && !c.is_whitespace())
        })
        .map(str::to_owned)
}
/// A naive time is taken as UTC; earlier than 2000-01-01 UTC is a sentinel.
fn parse_datetime(v: &Value) -> Option<DateTime<Utc>> {
    let parsed = crate::datetime::parse_datetime(wire_text(v)?)?;
    let utc = match parsed.offset {
        Some(_) => parsed.utc()?,
        None => parsed.local.and_utc(),
    };
    (utc.year() >= 2000).then_some(utc)
}
fn normalized_hash(s: &str) -> Option<String> {
    if s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(s.to_ascii_lowercase());
    }
    if s.len() != 32 {
        return None;
    }
    BASE32_NOPAD
        .decode(s.to_ascii_uppercase().as_bytes())
        .ok()
        .map(|v| HEXLOWER.encode(&v))
}
fn magnet_hashes(value: Option<&str>) -> Vec<String> {
    let Some(s) = value else { return vec![] };
    if !s
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("magnet:?"))
        || s.contains(['\t', '\r', '\n'])
    {
        return vec![];
    }
    form_urlencoded::parse(s[8..].split('#').next().unwrap_or("").as_bytes())
        .filter_map(|(k, v)| {
            (k == "xt"
                && v.get(..9)
                    .is_some_and(|p| p.eq_ignore_ascii_case("urn:btih:")))
            .then(|| normalized_hash(&v[9..]))
            .flatten()
        })
        .collect()
}
impl Release {
    /// Validate a parsed row. For untrusted bytes, decode the JSON with
    /// [`crate::wire_json::from_slice`] to preserve numeric token types.
    pub fn from_payload(v: &Value) -> Option<Self> {
        let text = |k: &str| wire_text(&v[k]).map(str::to_owned);
        let count = |k: &str| Magnitude::from_json(&v[k]);
        let positive = |k: &str| count(k).filter(|n| !n.is_zero());
        let (guid, magnet_url, download_url, info_hash) = (
            text("guid"),
            text("magnetUrl"),
            text("downloadUrl"),
            text("infoHash"),
        );
        let protocol = match text("protocol").as_deref().and_then(|s| s.parse().ok()) {
            Some(ReleaseProtocol::Torrent) => ReleaseProtocol::Torrent,
            Some(ReleaseProtocol::Usenet) => ReleaseProtocol::Usenet,
            _ if info_hash.is_some()
                || guid.as_deref().is_some_and(|s| {
                    s.get(..7)
                        .is_some_and(|p| p.eq_ignore_ascii_case("magnet:"))
                })
                || !magnet_hashes(magnet_url.as_deref()).is_empty()
                || !magnet_hashes(download_url.as_deref()).is_empty() =>
            {
                ReleaseProtocol::Torrent
            }
            _ => ReleaseProtocol::Unknown,
        };
        Some(Self {
            title: visible(&v["title"])?,
            indexer: text("indexer").unwrap_or_else(|| "?".into()),
            protocol,
            seeders: count("seeders"),
            size_bytes: positive("size"),
            published: parse_datetime(&v["publishDate"]),
            leechers: count("leechers"),
            files: positive("files"),
            category: v["categories"]
                .as_array()
                .and_then(|rows| rows.iter().find_map(|r| wire_text(&r["name"])))
                .map(str::to_owned),
            guid,
            magnet_url,
            download_url,
            info_hash,
            indexer_id: positive("indexerId"),
            info_url: text("infoUrl"),
        })
    }
    pub fn grab_target(&self) -> Option<(&Magnitude, &str)> {
        Some((self.indexer_id.as_ref()?, self.guid.as_deref()?))
    }
    pub fn can_grab(&self) -> bool {
        self.grab_target().is_some()
    }
    pub fn content_key(&self) -> Option<ContentKey> {
        let mut hashes = BTreeSet::new();
        if self.protocol == ReleaseProtocol::Torrent {
            hashes.extend(self.info_hash.as_deref().and_then(normalized_hash));
            for url in [&self.guid, &self.magnet_url, &self.download_url] {
                hashes.extend(magnet_hashes(url.as_deref()))
            }
            if hashes.len() == 1 {
                return hashes.pop_first().map(ContentKey::Hash);
            }
        }
        let (id, guid) = self.grab_target()?;
        Some(ContentKey::Listing(
            self.protocol,
            id.clone(),
            guid.to_owned(),
            self.title.clone(),
            hashes,
        ))
    }
    pub fn as_json(
        &self,
        position: usize,
        library_match: Option<&str>,
        suspect: Option<&str>,
        languages: &[String],
        kind: Option<&str>,
    ) -> Value {
        let published = self.published.map(|d| {
            d.to_rfc3339_opts(
                if d.timestamp_subsec_micros() == 0 {
                    SecondsFormat::Secs
                } else {
                    SecondsFormat::Micros
                },
                false,
            )
        });
        json!({"position":position,"title":self.title,"indexer":self.indexer,"protocol":self.protocol.as_str(),"seeders":self.seeders,"size":self.size_bytes,"publishDate":published,"infoHash":self.info_hash,"canGrab":self.can_grab(),"inLibrary":library_match.is_some(),"libraryMatch":library_match,"suspect":suspect,"languages":languages,"kind":kind})
    }
}

pub fn invalid_rows_note(kind: &str, count: usize) -> String {
    format!(
        "skipped {count} invalid {kind} row{}",
        if count == 1 { "" } else { "s" }
    )
}
fn parse_rows<T>(
    v: &Value,
    endpoint: &str,
    kind: &str,
    to_row: impl Fn(&Value) -> Option<T>,
) -> Result<ParsedRows<T>, String> {
    let items = v
        .as_array()
        .ok_or_else(|| format!("unexpected {endpoint} response: expected a JSON list"))?;
    let rows: Vec<_> = items.iter().filter_map(to_row).collect();
    let skipped = items.len() - rows.len();
    if skipped > 0 && rows.is_empty() {
        return Err(format!(
            "unexpected {endpoint} response: no valid {kind} rows; {} in this response",
            invalid_rows_note(kind, skipped)
        ));
    }
    Ok(ParsedRows { rows, skipped })
}
/// Validate a parsed search payload. Decode untrusted bytes with
/// [`crate::wire_json::from_slice`] before calling this function.
pub fn parse_search_payload(v: &Value) -> Result<ParsedRows<Release>, String> {
    parse_search_for_indexers(v, &[])
}

/// Missing IDs are display-only. Never allow a different indexer's target
/// into ranking, mirror selection or a grab for a restricted search.
pub(crate) fn parse_search_for_indexers(
    v: &Value,
    ids: &[Magnitude],
) -> Result<ParsedRows<Release>, String> {
    parse_rows(v, "search", "release", |row| {
        Release::from_payload(row).filter(|release| {
            ids.is_empty()
                || release
                    .indexer_id
                    .as_ref()
                    .is_none_or(|id| ids.contains(id))
        })
    })
}
/// Validate a parsed indexer payload. Decode untrusted bytes with
/// [`crate::wire_json::from_slice`] before calling this function.
pub fn parse_indexer_payload(v: &Value) -> Result<ParsedRows<IndexerRef>, String> {
    parse_rows(v, "indexer", "indexer", |v| {
        Some(IndexerRef {
            indexer_id: Magnitude::from_json(&v["id"]).filter(|n| !n.is_zero())?,
            name: visible(&v["name"])?,
            enabled: v["enable"].as_bool()?,
        })
    })
}
#[derive(Debug, Default)]
pub struct GrabPlan {
    pub send: Vec<usize>,
    pub ungrabbable: Vec<usize>,
    pub shared: Vec<(usize, usize)>,
}
/// Tally of one grab batch. Picks omitted as shared targets count toward
/// completion: their content was sent through the pick they share with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GrabSummary {
    pub requested: usize,
    pub attempted: usize,
    pub succeeded: usize,
    pub skipped: usize,
    pub shared: usize,
}
impl GrabSummary {
    pub fn failed(&self) -> usize {
        self.attempted.saturating_sub(self.succeeded)
    }
    pub fn complete(&self) -> bool {
        self.succeeded + self.shared == self.requested
    }
}
/// IDs supplied by the caller are retained so confirmations can name the original picks.
pub fn plan_grabs<'a>(picks: impl IntoIterator<Item = (usize, &'a Release)>) -> GrabPlan {
    use std::collections::hash_map::Entry;
    let mut first = HashMap::new();
    let mut plan = GrabPlan::default();
    for (id, r) in picks {
        match r.grab_target().map(|target| first.entry(target)) {
            None => plan.ungrabbable.push(id),
            Some(Entry::Occupied(e)) => plan.shared.push((id, *e.get())),
            Some(Entry::Vacant(e)) => {
                e.insert(id);
                plan.send.push(id)
            }
        }
    }
    plan
}
