//! Terminal-safe text, cell fitting, and shared display units.
use crate::models::{Magnitude, Release, ReleaseProtocol};
use crate::python::DECIMAL_PRECISION;
use chrono::{DateTime, Utc};
use num_bigint::BigUint;
use regex::Regex;
use std::cmp::Ordering;
use std::fmt;
use std::sync::LazyLock;

mod cell_table;
mod discovery;
mod library;
pub use library::{StatusCache, library_counts, show_status};
#[cfg(feature = "terminal")]
pub(crate) use library::{format_episode_ranges, format_ready_summary};
#[cfg(feature = "terminal")]
mod wrap;

#[cfg(feature = "terminal")]
pub(crate) use wrap::{content_lines, crop_cells, divide_line};

const ZWJ: char = '\u{200d}';
const VS16: char = '\u{fe0f}';

/// Where an inclusive code point range lies relative to `cp`.
fn range_order(start: u32, end: u32, cp: u32) -> Ordering {
    if end < cp {
        Ordering::Less
    } else if start > cp {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn table_width(table: &[cell_table::Widths], cp: u32) -> Option<u8> {
    table
        .binary_search_by(|&(start, end, _)| range_order(start, end, cp))
        .map(|i| table[i].2)
        .ok()
}

/// The index into `cell_table::VERSIONS` of the table Rich's `load("auto")`
/// picks for a `UNICODE_VERSION` value: the latest when unset or not
/// dotted integers, otherwise the newest version not above it.
fn unicode_version_index(value: Option<&str>) -> usize {
    let latest = cell_table::VERSIONS.len() - 1;
    // Python's int(), saturated: only the order against small versions matters.
    let part = |s: &str| {
        crate::python::python_int_text(s).map(|text| {
            text.parse::<i128>().unwrap_or_else(|_| {
                if text.starts_with('-') {
                    i128::MIN
                } else {
                    i128::MAX
                }
            })
        })
    };
    let Some(parts) = value.and_then(|v| v.split('.').map(part).collect::<Option<Vec<_>>>()) else {
        return latest;
    };
    let mut version = [0; 3];
    for (slot, n) in version.iter_mut().zip(parts) {
        *slot = n;
    }
    let version = (version[0], version[1], version[2]);
    match cell_table::VERSIONS.binary_search_by(|v| v.number.cmp(&version)) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    }
}

/// Rich reads `UNICODE_VERSION` once per process, on first measurement.
static UNICODE_VERSION: LazyLock<usize> =
    LazyLock::new(|| unicode_version_index(std::env::var("UNICODE_VERSION").ok().as_deref()));

/// Rich's `cell_len` of one character under the selected `UNICODE_VERSION`
/// table: controls and joiners take no cells.
pub fn char_cells(c: char) -> usize {
    let cp = u32::from(c);
    if (1..32).contains(&cp) || (0x7f..0xa0).contains(&cp) || c == ZWJ || c == VS16 {
        return 0;
    }
    // Each older version lists only where it differs from the next newer one.
    cell_table::VERSIONS[*UNICODE_VERSION..]
        .iter()
        .find_map(|v| table_width(v.changes, cp))
        .or_else(|| table_width(cell_table::LATEST, cp))
        .map_or(1, usize::from)
}

fn emoji_widens(c: char) -> bool {
    cell_table::NARROW_TO_WIDE
        .binary_search_by(|&(a, b)| range_order(a, b, c.into()))
        .is_ok()
}

/// Rich's `cell_len`: a joiner hides the character after it, and VS16 widens
/// the last measured narrow emoji-capable character.
pub fn cell_len(value: &str) -> usize {
    measure_cells(value.chars())
}

pub(crate) fn measure_cells(mut chars: impl Iterator<Item = char>) -> usize {
    let mut total = 0;
    let mut last = None;
    while let Some(c) = chars.next() {
        match c {
            ZWJ => {
                chars.next();
            }
            VS16 => {
                let widens = last.take().is_some_and(emoji_widens);
                total += usize::from(widens);
            }
            _ => {
                let width = char_cells(c);
                if width > 0 {
                    last = Some(c);
                    total += width;
                }
            }
        }
    }
    total
}

/// Return exclusive character offsets and widths using Rich 14.3.4's
/// `cells.split_graphemes` rules. Attached marks stay with their base glyph
/// when a styled line is cropped or folded.
#[cfg(feature = "terminal")]
pub(crate) fn cell_spans(chars: impl Iterator<Item = char>) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut chars = chars.enumerate();
    let mut last = None;
    while let Some((i, c)) = chars.next() {
        let mut end = i + 1;
        if let Some(span) = spans.last_mut() {
            if c == ZWJ {
                if let Some((joined, _)) = chars.next() {
                    end = joined + 1;
                }
                span.0 = end;
                continue;
            }
            if c == VS16 {
                span.0 = end;
                if last.take().is_some_and(emoji_widens) {
                    span.1 += 1;
                }
                continue;
            }
        }
        let width = char_cells(c);
        if width != 0 {
            last = Some(c);
        } else if let Some(span) = spans.last_mut() {
            span.0 = end;
            continue;
        }
        spans.push((end, width));
    }
    spans
}

static NONPRINTING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{C}\p{Z}&&[^ ]]").expect("static Unicode categories"));
pub(crate) fn printable(c: char) -> bool {
    !NONPRINTING.is_match(c.encode_utf8(&mut [0; 4]))
}
pub fn terminal_text(s: &str) -> String {
    NONPRINTING
        .replace_all(s, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
pub fn terminal_lines(s: &str) -> Vec<String> {
    static BREAK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\r\n|[\n\r\x0b\x0c\x1c-\x1e\x{85}\x{2028}\x{2029}]")
            .expect("static line breaks")
    });
    let mut lines: Vec<_> = BREAK
        .split(s)
        .map(|line| {
            let mut r = String::new();
            let mut col = 0;
            for c in line.chars() {
                if c == '\t' {
                    let n = 4 - col % 4;
                    r.extend(std::iter::repeat_n(' ', n));
                    col += n
                } else {
                    r.push(if printable(c) { c } else { ' ' });
                    col += 1
                }
            }
            r.trim_end().to_owned()
        })
        .collect();
    if !s.is_empty()
        && lines.last().is_some_and(String::is_empty)
        && BREAK
            .find_iter(s)
            .last()
            .is_some_and(|m| m.end() == s.len())
    {
        lines.pop();
    }
    lines
}
/// The longest prefix whose characters, measured one at a time, fit `budget`.
fn head(value: &str, budget: usize) -> &str {
    let mut used = 0;
    for (i, c) in value.char_indices() {
        used += char_cells(c);
        if used > budget {
            return &value[..i];
        }
    }
    value
}
/// Fits the whole value by `cell_len` and cuts per character, as Python does.
pub fn ellipsize(value: &str, limit: usize) -> String {
    if cell_len(value) <= limit {
        return value.to_owned();
    }
    if limit <= 1 {
        return head(value, limit).to_owned();
    }
    head(value, limit - 1).to_owned() + "…"
}
pub fn ellipsize_middle(value: &str, limit: usize) -> String {
    if limit <= 1 || cell_len(value) <= limit {
        return ellipsize(value, limit);
    }
    let tail_budget = (limit - 1) / 2;
    let mut out = head(value, limit - 1 - tail_budget)
        .trim_end_matches(ZWJ)
        .to_owned();
    out.push('…');
    let mut start = value.len();
    let mut used = 0;
    for (i, c) in value.char_indices().rev() {
        let width = char_cells(c);
        if width == 0 {
            continue;
        }
        if used + width > tail_budget {
            break;
        }
        used += width;
        start = i;
    }
    out.push_str(&value[start..]);
    out
}
fn rounded(n: &BigUint, denominator: BigUint) -> BigUint {
    let floor = n / &denominator;
    let twice_rem = (n - &floor * &denominator) << 1;
    let up = twice_rem > denominator || (twice_rem == denominator && floor.bit(0));
    floor + u8::from(up)
}
fn fixed(n: BigUint, places: u32) -> String {
    if places == 0 {
        return n.to_string();
    }
    let digits = format!("{:0width$}", n, width = places as usize + 1);
    let (whole, fraction) = digits.split_at(digits.len() - places as usize);
    format!("{whole}.{fraction}")
}
fn quantized_size(n: &BigUint, compact: bool) -> Option<String> {
    if n < &BigUint::from(if compact { 1000u16 } else { 1024u16 }) {
        return Some(format!("{n}{}B", if compact { "" } else { " " }));
    }
    let ten = BigUint::from(10u8);
    let quantum_limit = ten.pow(DECIMAL_PRECISION as u32);
    // Even KiB rounded to an integer cannot fit for these magnitudes. Avoid
    // constructing large intermediate decimal powers just to fail quantize.
    if n >= &(&quantum_limit << 10) {
        return None;
    }
    let mut coefficient = n.clone();
    let mut scale = 0;
    for (i, unit) in ["K", "M", "G", "T", "P"].into_iter().enumerate() {
        // Divide by 1024, exactly, then apply Decimal's 28 significant digits
        // before quantizing for display. Repeat on promotion, just as Python does.
        coefficient *= 9_765_625u32;
        scale += 10;
        let dropped = coefficient
            .to_string()
            .len()
            .saturating_sub(DECIMAL_PRECISION) as u32;
        coefficient = rounded(&coefficient, ten.pow(dropped));
        scale -= dropped as i32;
        for places in (if compact { 0..=2 } else { 2..=2 }).rev() {
            let shift = scale - places as i32;
            let shown = if shift >= 0 {
                rounded(&coefficient, ten.pow(shift as u32))
            } else {
                &coefficient * ten.pow(shift.unsigned_abs())
            };
            if shown >= quantum_limit {
                return None;
            }
            if compact {
                if shown < 1000u16.into() || (i == 4 && places == 0) {
                    return Some(format!("{}{unit}", fixed(shown, places)));
                }
            } else if shown < 102400u32.into() || i == 4 {
                return Some(format!("{} {unit}iB", fixed(shown, places)));
            }
        }
    }
    unreachable!("last unit is unbounded")
}
pub(crate) fn size(n: &BigUint, compact: bool) -> String {
    quantized_size(n, compact).unwrap_or_else(|| {
        // The coefficient does not fit the Decimal context. Keep human output
        // short and clearly approximate; the domain still holds the exact value.
        let digits = n.to_string();
        format!(
            "~{}.{}e+{} B",
            &digits[..1],
            &digits[1..3],
            digits.len() - 1
        )
    })
}

/// Whether the standard (not approximate) CLI size rendering is available.
#[cfg(feature = "terminal")]
pub(crate) fn human_size_fits(n: Option<&Magnitude>) -> bool {
    n.is_none_or(|n| quantized_size(n.as_biguint(), false).is_some())
}

pub fn human_size(n: Option<&Magnitude>) -> String {
    n.map_or_else(|| "?".into(), |n| size(n.as_biguint(), false))
}
pub fn compact_size(n: Option<&Magnitude>) -> String {
    n.map_or_else(|| "?".into(), |n| size(n.as_biguint(), true))
}
pub fn human_age(published: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(p) = published else {
        return "?".into();
    };
    if p > now {
        return "now".into();
    }
    let seconds = (now - p).num_seconds();
    let (divisor, suffix) = match seconds {
        0..=59 => return "<1m".into(),
        60..=3599 => (60.0, "m"),
        3600..=172799 => (3600.0, "h"),
        172800..=5183999 => (86400.0, "d"),
        n if (n as f64) < 24.0 * 30.44 * 86400.0 => (30.44 * 86400.0, "mo"),
        _ => (365.25 * 86400.0, "y"),
    };
    format!("{}{suffix}", (seconds as f64 / divisor) as u64)
}
pub fn grouped(n: impl std::fmt::Display) -> String {
    let s = n.to_string();
    let mut output = String::new();
    for (i, c) in s.char_indices() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            output.push(',')
        }
        output.push(c)
    }
    output
}
/// How healthy a torrent swarm looks; both UIs color seeder counts by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedTier {
    Strong,
    Healthy,
    Weak,
}
pub fn seed_tier(seeders: &Magnitude) -> SeedTier {
    if seeders >= &100.into() {
        SeedTier::Strong
    } else if seeders >= &20.into() {
        SeedTier::Healthy
    } else {
        SeedTier::Weak
    }
}
/// Labels are result numbers, or `head.alternate` for a folded alternate.
pub fn shared_target_note(omitted: impl fmt::Display, kept: impl fmt::Display) -> String {
    format!(
        "Result {omitted} shares a Prowlarr target with result {kept}; omitted from this batch."
    )
}
pub fn shared_target_omissions(count: usize) -> String {
    format!(
        "{count} shared-target pick{} omitted",
        if count == 1 { "" } else { "s" }
    )
}
pub fn seeders_span(releases: &[&Release]) -> Option<String> {
    let mut counts = releases
        .iter()
        .filter(|r| r.protocol == ReleaseProtocol::Torrent)
        .filter_map(|r| r.seeders.as_ref());
    let first = counts.next()?;
    let (lo, hi) = counts.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v)));
    Some(if lo == hi {
        grouped(lo)
    } else {
        format!("{}–{}", grouped(lo), grouped(hi))
    })
}
fn total_size<'a>(releases: impl IntoIterator<Item = &'a Release>) -> Option<BigUint> {
    releases
        .into_iter()
        .map(|r| r.size_bytes.as_ref().map(Magnitude::as_biguint))
        .sum()
}

#[cfg(feature = "terminal")]
pub(crate) fn confirmation_size_fits<'a>(releases: impl IntoIterator<Item = &'a Release>) -> bool {
    total_size(releases).is_none_or(|n| quantized_size(&n, false).is_some())
}

pub fn confirmation_summary(releases: &[&Release]) -> String {
    let mut parts = vec![format!(
        "{} release{}",
        releases.len(),
        if releases.len() == 1 { "" } else { "s" }
    )];
    if let Some(total) = total_size(releases.iter().copied()) {
        parts.push(format!("{} total", size(&total, false)))
    }
    if let Some(span) = seeders_span(releases) {
        parts.push(format!("seeders {span}"))
    }
    parts.join(" · ")
}
