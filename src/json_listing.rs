//! Typed rows for the CLI's `--json` listing contract.
//!
//! Field order, names and null handling are part of the documented output;
//! see `docs/compatibility.md`.
use std::io::{self, Write};

use serde::{Serialize, Serializer};
use time::UtcDateTime;

use crate::models::{Magnitude, Release, ReleaseProtocol};
use crate::results::Suspicion;
use crate::titles::{Kind, release_kind, release_languages};

/// One listed release, serialized in declaration order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JsonRow<'a> {
    /// One-based position in the filtered, ranked and capped listing.
    pub position: usize,
    pub title: &'a str,
    pub indexer: &'a str,
    #[serde(serialize_with = "protocol")]
    pub protocol: ReleaseProtocol,
    pub seeders: Option<&'a Magnitude>,
    pub size: Option<&'a Magnitude>,
    #[serde(serialize_with = "publish_date")]
    pub publish_date: Option<UtcDateTime>,
    pub info_hash: Option<&'a str>,
    pub can_grab: bool,
    pub in_library: bool,
    pub library_match: Option<&'a str>,
    #[serde(serialize_with = "suspect")]
    pub suspect: Option<&'a Suspicion>,
    /// Inferred audio languages in name order.
    pub languages: Vec<&'static str>,
    /// `None` when the classification is uncertain.
    #[serde(serialize_with = "kind")]
    pub kind: Option<Kind>,
}

impl<'a> JsonRow<'a> {
    pub fn new(
        position: usize,
        release: &'a Release,
        library_match: Option<&'a str>,
        suspect: Option<&'a Suspicion>,
    ) -> Self {
        let kind = release_kind(&release.title);
        Self {
            position,
            title: &release.title,
            indexer: &release.indexer,
            protocol: release.protocol,
            seeders: release.seeders.as_ref(),
            size: release.size_bytes.as_ref(),
            publish_date: release.published,
            info_hash: release.info_hash.as_deref(),
            can_grab: release.can_grab(),
            in_library: library_match.is_some(),
            library_match,
            suspect,
            languages: release_languages(&release.title).into_iter().collect(),
            kind: (kind != Kind::Unknown).then_some(kind),
        }
    }
}

/// Writes the listing as one pretty-printed array followed by a newline.
pub fn write_listing(mut out: impl Write, rows: &[JsonRow<'_>]) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut out, rows).map_err(io::Error::from)?;
    writeln!(out)
}

fn protocol<S: Serializer>(value: &ReleaseProtocol, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(value.as_str())
}

fn suspect<S: Serializer>(value: &Option<&Suspicion>, s: S) -> Result<S::Ok, S::Error> {
    value.map(Suspicion::reason).serialize(s)
}

fn kind<S: Serializer>(value: &Option<Kind>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(kind) => s.collect_str(kind),
        None => s.serialize_none(),
    }
}

/// UTC with `+00:00` (not `Z`) and either no fraction or exactly six
/// fractional digits, including trailing zeros.
fn publish_date<S: Serializer>(value: &Option<UtcDateTime>, s: S) -> Result<S::Ok, S::Error> {
    let Some(d) = value else {
        return s.serialize_none();
    };
    let (hour, minute, second, micros) = d.as_hms_micro();
    let date = d.date();
    if micros == 0 {
        s.collect_str(&format_args!(
            "{date}T{hour:02}:{minute:02}:{second:02}+00:00"
        ))
    } else {
        s.collect_str(&format_args!(
            "{date}T{hour:02}:{minute:02}:{second:02}.{micros:06}+00:00"
        ))
    }
}
