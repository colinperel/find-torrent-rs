//! Map Prowlarr's wire fields into releases and indexer references.

use serde_json::Value;
use std::collections::HashMap;
use time::UtcDateTime;

use crate::models::{
    IndexerRef, Magnitude, ParsedRows, Release, ReleaseProtocol, invalid_rows_note, magnet_hashes,
    wire_text,
};

fn visible(v: &Value) -> Option<String> {
    wire_text(v)
        .filter(|s| {
            s.chars()
                .any(|c| crate::formatting::printable(c) && !c.is_whitespace())
        })
        .map(str::to_owned)
}

/// A naive time is taken as UTC; earlier than 2000-01-01 UTC is a sentinel.
fn parse_datetime(v: &Value) -> Option<UtcDateTime> {
    let parsed = crate::datetime::parse_datetime(wire_text(v)?)?;
    let utc = match parsed.offset {
        Some(_) => parsed.utc()?,
        None => parsed.local.as_utc(),
    };
    (utc.year() >= 2000).then_some(utc)
}

impl Release {
    /// Validate a parsed row. For untrusted bytes, decode the JSON with
    /// [`crate::decode_provider_json`] to preserve numeric token types.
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
/// [`crate::decode_provider_json`] before calling this function.
pub fn parse_search_payload(v: &Value) -> Result<ParsedRows<Release>, String> {
    parse_search_for_indexers(v, &[])
}

/// Missing IDs are display-only. Never allow a different indexer's target
/// into ranking, mirror selection or a grab for a restricted search.
pub(super) fn parse_search_for_indexers(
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
/// [`crate::decode_provider_json`] before calling this function.
pub fn parse_indexer_payload(v: &Value) -> Result<ParsedRows<IndexerRef>, String> {
    let ParsedRows { rows, mut skipped } = parse_rows(v, "indexer", "indexer", |v| {
        Some(IndexerRef {
            indexer_id: Magnitude::from_json(&v["id"]).filter(|n| !n.is_zero())?,
            name: visible(&v["name"])?,
            enabled: v["enable"].as_bool()?,
        })
    })?;

    // Resolve IDs before name or enable filtering. None invalidates the
    // entire group, including earlier copies and any later repeats.
    let mut first = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        let slot = first.entry(row.indexer_id.clone()).or_insert(Some(i));
        if slot.is_some_and(|j| rows[j] != *row) {
            *slot = None;
        }
    }
    let mut unique = Vec::with_capacity(first.len());
    for (i, row) in rows.into_iter().enumerate() {
        match first[&row.indexer_id] {
            Some(j) if i == j => unique.push(row),
            Some(_) => {}
            None => skipped += 1,
        }
    }
    if unique.is_empty() && skipped > 0 {
        return Err(format!(
            "unexpected indexer response: conflicting IDs; {}",
            invalid_rows_note("indexer", skipped)
        ));
    }
    Ok(ParsedRows {
        rows: unique,
        skipped,
    })
}
