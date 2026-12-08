//! Validated domain records and shared option parsers.
use crate::titles::{casefold, decimal_digit};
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
pub const DEFAULT_SEARCH_LIMIT: usize = 400;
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
/// Python's `str.isspace`, which `str.strip` uses.
fn python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}
fn python_strip(s: &str) -> &str {
    s.trim_matches(python_space)
}
/// Python's `repr` of a string, which escapes nonprintable characters.
fn python_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => out.extend(['\\', c]),
            c if crate::formatting::printable(c) => out.push(c),
            c if u32::from(c) < 0x100 => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c if u32::from(c) < 0x10000 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push_str(&format!("\\U{:08x}", u32::from(c))),
        }
    }
    out.push(quote);
    out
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
/// Python's `int(value)`: optional sign, Unicode decimal digits with single
/// `_` separators, and surrounding whitespace. Unlike `str.strip`, `int`
/// keeps U+001C..U+001F, so Rust's `trim` matches it. Returns the sign and
/// the magnitude, which is None beyond `u64`.
fn python_int(value: &str) -> Option<(bool, Option<u64>)> {
    let value = value.trim();
    let (negative, digits) = match value.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let mut magnitude = Some(0u64);
    let mut after_digit = false;
    for c in digits.chars() {
        if c == '_' && after_digit {
            after_digit = false;
            continue;
        }
        let digit = decimal_digit(c)?;
        magnitude = magnitude.and_then(|n| n.checked_mul(10)?.checked_add(digit.into()));
        after_digit = true;
    }
    after_digit.then_some((negative, magnitude))
}
pub fn nonnegative_int(value: &str) -> Result<u64, String> {
    match python_int(value) {
        None => Err("must be an integer".into()),
        Some((true, n)) if n != Some(0) => Err("cannot be negative".into()),
        Some((_, n)) => n.ok_or_else(|| format!("must be {} or less", u64::MAX)),
    }
}
pub fn positive_int(value: &str) -> Result<usize, String> {
    match python_int(value) {
        None => Err("must be an integer".into()),
        Some((true, _) | (false, Some(0))) => Err("must be 1 or greater".into()),
        Some((false, n)) => n
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| format!("must be {} or less", usize::MAX)),
    }
}

pub fn size_to_bytes(s: &str) -> Result<u64, String> {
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
                "unknown size unit '{unit}'; use one of: b, g, gb, gib, k, kb, kib, m, mb, mib, t, tb, tib"
            ));
        }
    };
    decimal_size(&parts[1], fraction, unit)
}

/// `Decimal(number) * unit` rounded half-even to Python's default 28
/// significant digits, then the ceiling in bytes.
fn decimal_size(integer: &str, fraction: &str, unit: u64) -> Result<u64, String> {
    const PRECISION: usize = 28;
    // The exact product's coefficient, least significant digit first.
    let mut digits = Vec::new();
    let mut carry = 0;
    for b in integer.bytes().chain(fraction.bytes()).rev() {
        let n = u64::from(b - b'0') * unit + carry;
        digits.push(n % 10);
        carry = n / 10;
    }
    while carry > 0 {
        digits.push(carry % 10);
        carry /= 10;
    }
    while digits.last() == Some(&0) {
        digits.pop();
    }
    let mut dropped = 0;
    if digits.len() > PRECISION {
        dropped = digits.len() - PRECISION;
        let half = digits[dropped - 1];
        let sticky = digits[..dropped - 1].iter().any(|&d| d != 0);
        let round_up = half > 5 || (half == 5 && (sticky || digits[dropped] % 2 == 1));
        digits.drain(..dropped);
        if round_up {
            let nines = digits.iter().take_while(|&&d| d == 9).count();
            digits[..nines].fill(0);
            match digits.get_mut(nines) {
                Some(d) => *d += 1,
                None => digits.push(1),
            }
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
    std::iter::repeat_n(0, zeros)
        .chain(whole.iter().copied())
        .rev()
        .try_fold(0u64, |n, d| n.checked_mul(10)?.checked_add(d))
        .and_then(|n| n.checked_add(u64::from(partial)))
        .ok_or_else(|| format!("must be {} bytes or less", u64::MAX))
}

pub fn split_nonempty_csv<'a>(s: &'a str, label: &str) -> Result<Vec<&'a str>, String> {
    let parts: Vec<_> = s.split(',').map(python_strip).collect();
    if parts.contains(&"") {
        Err(format!("{label} contains an empty item"))
    } else {
        Ok(parts)
    }
}

pub fn category_ids(s: &str) -> Result<Vec<u64>, String> {
    let mut result = Vec::new();
    for part in split_nonempty_csv(s, "category list")? {
        let id=match casefold(part).as_str(){
            "console"|"games"=>1000,"movie"|"movies"=>2000,"audio"|"music"=>3000,
            "apps"|"pc"|"software"=>4000,"tv"=>5000,"xxx"=>6000,"book"|"books"=>7000,"other"=>8000,
            _=> nonnegative_int(part).map_err(|err| match err.as_str() {
                "cannot be negative" => "category ids cannot be negative".to_owned(),
                "must be an integer" => format!("{} is neither an integer category id nor one of: apps, audio, book, books, console, games, movie, movies, music, other, pc, software, tv, xxx", python_repr(part)),
                _ => format!("category id {err}"),
            })?,
        };
        if !result.contains(&id) {
            result.push(id)
        }
    }
    Ok(result)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigDefaults {
    pub min_seeders: Option<u64>,
    pub max_size_bytes: Option<u64>,
    pub resolution: Option<BTreeSet<String>>,
    pub protocol_filter: Option<ProtocolFilter>,
    pub sort_order: Option<SortOrder>,
    pub english_only: Option<bool>,
    pub hide_suspect: Option<bool>,
    pub hide_in_library: Option<bool>,
    pub season_only: Option<bool>,
    pub categories: Option<Vec<u64>>,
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
    pub defaults: ConfigDefaults,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Release {
    pub title: String,
    pub indexer: String,
    pub protocol: ReleaseProtocol,
    pub seeders: Option<u64>,
    pub size_bytes: Option<u64>,
    pub published: Option<DateTime<Utc>>,
    pub info_hash: Option<String>,
    pub guid: Option<String>,
    pub indexer_id: Option<u64>,
    pub leechers: Option<u64>,
    pub files: Option<u64>,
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
    Listing(ReleaseProtocol, u64, String, String, BTreeSet<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexerRef {
    pub indexer_id: u64,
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
    pub fn from_payload(v: &Value) -> Option<Self> {
        let text = |k: &str| wire_text(&v[k]).map(str::to_owned);
        let positive = |k: &str| v[k].as_u64().filter(|n| *n > 0);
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
            seeders: v["seeders"].as_u64(),
            size_bytes: positive("size"),
            published: parse_datetime(&v["publishDate"]),
            leechers: v["leechers"].as_u64(),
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
    pub fn grab_target(&self) -> Option<(u64, &str)> {
        Some((self.indexer_id?, self.guid.as_deref()?))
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
            id,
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
pub fn parse_search_payload(v: &Value) -> Result<ParsedRows<Release>, String> {
    parse_rows(v, "search", "release", Release::from_payload)
}
pub fn parse_indexer_payload(v: &Value) -> Result<ParsedRows<IndexerRef>, String> {
    parse_rows(v, "indexer", "indexer", |v| {
        Some(IndexerRef {
            indexer_id: v["id"].as_u64().filter(|n| *n > 0)?,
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
