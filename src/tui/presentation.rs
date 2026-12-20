//! Cell budgets and styled text shared by the keyboard UI.

mod title;

pub use title::AnalyzedTitle;
#[cfg(test)]
pub use title::title_cell;

use crate::formatting::{
    SeedTier, cell_len, cell_spans, grouped, human_size, seed_tier, seeders_span, size,
    terminal_text,
};
use crate::models::{Magnitude, Release, ReleaseProtocol, SortOrder};
use crate::results::Suspicion;
use crate::titles::{QUALITY_ROLES, QualityLabels, quality_labels};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::{ops::Range, sync::LazyLock};

pub struct TuiWidth;
impl TuiWidth {
    pub const FLOOR: usize = 80;
    pub const COMFORTABLE: usize = 100;
    pub const AGE_FLOOR: usize = 72;
    pub const TITLE_FLOOR: usize = 30;
    pub const TITLE_MAX: usize = 64;
    pub const INDEXER: usize = Self::COMFORTABLE;
    pub const LEECH: usize = Self::COMFORTABLE;
    pub const QUALITY: usize = 120;
    pub const RES_CELLS: usize = 5;
    pub const SEED_CELLS: usize = 5;
    pub const SIZE_CELLS: usize = 5;
    pub const AGE_CELLS: usize = 4;
    pub const INDEXER_CELLS: usize = 14;
    pub const QUALITY_CELLS: usize = 30;
    pub const QUALITY_MAX_CELLS: usize = 64;
    pub const INDEXER_MAX_CELLS: usize = 40;
    pub const QUALITY_TITLE_MIN: usize = 42;
    pub const DIALOG: usize = 120;
    pub const DIALOG_CELLS: usize = 96;
    pub const DIALOG_CHROME: usize = 4;
}

pub const MUTED: Style = Style::new().fg(Color::DarkGray);
pub const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
pub const REVERSED: Style = Style::new().add_modifier(Modifier::REVERSED);
pub const ACCENT: Style = Style::new().fg(Color::Magenta);
pub const WARNING: Style = Style::new().fg(Color::Yellow);
pub const ERROR: Style = Style::new().fg(Color::Red);
pub const SUCCESS: Style = Style::new().fg(Color::Green);
pub const LIB_GLYPH: &str = "◆";
pub const SELECTED_GLYPH: &str = "▪";
pub const GRABBED_GLYPH: &str = "✓";
pub const NOT_GRABBABLE_GLYPH: &str = "–";
pub const SUSPECT_GLYPH: &str = "!";
pub const SPINNER_FRAMES: [&str; 4] = ["◐", "◓", "◑", "◒"];

/// Spell the limit for an editable field without the rounding of `human_size`.
pub(super) fn lossless_size(bytes: Option<&Magnitude>) -> String {
    let Some(bytes) = bytes else {
        return String::new();
    };
    let number = bytes.as_biguint();
    for (unit, shift) in [('T', 40), ('G', 30), ('M', 20), ('K', 10)] {
        if number.trailing_zeros().is_some_and(|zeros| zeros >= shift) {
            return format!("{}{unit}", number >> shift);
        }
    }
    format!("{bytes}B")
}

pub fn color_style(mut style: Style, no_color: bool) -> Style {
    if no_color {
        style.fg = None;
        style.bg = None;
        style.underline_color = None;
    }
    style
}

pub(super) fn draw_line(buf: &mut Buffer, area: Rect, line: &Line<'_>, no_color: bool) {
    if area.is_empty() {
        return;
    }
    if !no_color {
        buf.set_line(area.x, area.y, line, area.width);
        return;
    }
    let mut x = area.x;
    for span in &line.spans {
        let remaining = area.right().saturating_sub(x);
        if remaining == 0 {
            break;
        }
        let style = color_style(line.style.patch(span.style), true);
        (x, _) = buf.set_stringn(x, area.y, &span.content, usize::from(remaining), style);
    }
}

pub(super) fn scrollbar(buf: &mut Buffer, area: Rect, offset: usize, count: usize, no_color: bool) {
    let visible = usize::from(area.height);
    if count <= visible || area.is_empty() {
        return;
    }
    let height = (visible * visible / count).max(1);
    let max_scroll = count - visible;
    let start = (visible - height) * offset.min(max_scroll) / max_scroll;
    let x = area.right() - 1;
    for i in 0..visible {
        let thumb = (start..start + height).contains(&i);
        buf.set_string(
            x,
            area.y + i as u16,
            if thumb { "┃" } else { "│" },
            color_style(if thumb { BOLD } else { MUTED }, no_color),
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnLayout {
    pub width: usize,
    pub title: usize,
    pub proto_word: bool,
    pub show_age: bool,
    pub show_indexer: bool,
    pub show_leech: bool,
    pub show_quality: bool,
}
impl ColumnLayout {
    pub fn for_width(width: usize, show_protocol: bool, show_library: bool) -> Self {
        let proto_word = width >= TuiWidth::COMFORTABLE;
        let show_age = width >= TuiWidth::AGE_FLOOR;
        let mut fixed = 3
            + 1
            + TuiWidth::RES_CELLS
            + TuiWidth::SEED_CELLS
            + TuiWidth::SIZE_CELLS
            + if show_age { TuiWidth::AGE_CELLS + 1 } else { 0 }
            + 6
            + 1
            + usize::from(show_library); // gaps, right padding, flush library mark
        if show_protocol {
            fixed += if proto_word { 8 } else { 2 };
        }
        let indexer_cost = TuiWidth::INDEXER_CELLS + 1;
        let show_indexer = width >= TuiWidth::INDEXER
            && width.saturating_sub(fixed + indexer_cost) >= TuiWidth::TITLE_FLOOR;
        if show_indexer {
            fixed += indexer_cost;
        }
        let leech_cost = TuiWidth::SEED_CELLS + 1;
        let show_leech = width >= TuiWidth::LEECH
            && width.saturating_sub(fixed + leech_cost) >= TuiWidth::TITLE_FLOOR;
        if show_leech {
            fixed += leech_cost;
        }
        let quality_cost = TuiWidth::QUALITY_CELLS - TuiWidth::RES_CELLS;
        let show_quality = width >= TuiWidth::QUALITY
            && width.saturating_sub(fixed + quality_cost) >= TuiWidth::QUALITY_TITLE_MIN;
        if show_quality {
            fixed += quality_cost;
        }
        Self {
            width,
            title: width.saturating_sub(fixed).max(TuiWidth::TITLE_FLOOR),
            proto_word,
            show_age,
            show_indexer,
            show_leech,
            show_quality,
        }
    }
}

pub fn sort_header(order: SortOrder) -> Option<(&'static str, &'static str)> {
    Some(match order {
        SortOrder::Quality => ("quality", "▼"),
        SortOrder::Seeders => ("seed", "▼"),
        SortOrder::Largest => ("size", "▼"),
        SortOrder::Newest => ("age", "▼"),
        SortOrder::Smallest => ("size", "▲"),
        SortOrder::Oldest => ("age", "▲"),
        SortOrder::Title => ("title", "▲"),
        SortOrder::Indexer => ("indexer", "▲"),
        SortOrder::Prowlarr => return None,
    })
}

pub fn key_hints(
    hints: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
) -> Line<'static> {
    spaced_key_hints(hints, "  ")
}

pub(super) fn spaced_key_hints(
    hints: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    gap: &'static str,
) -> Line<'static> {
    let mut text = Line::default();
    for (key, label) in hints {
        if !text.spans.is_empty() {
            text.push_span(gap);
        }
        text.push_span(Span::styled(key.into(), ACCENT.patch(BOLD)));
        let label = label.into();
        if !label.is_empty() {
            text.push_span(format!(" {label}"));
        }
    }
    text
}

pub(super) fn plain(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

pub(super) fn line_width(line: &Line<'_>) -> usize {
    crate::formatting::measure_cells(line.spans.iter().flat_map(|span| span.content.chars()))
}

fn line_slice(line: &Line<'_>, range: Range<usize>) -> Line<'static> {
    let mut index = 0;
    let mut result = Line::default().style(line.style);
    for span in &line.spans {
        let len = span.content.len();
        let start = range.start.saturating_sub(index);
        let end = (range.end.saturating_sub(index)).min(len);
        if start < end {
            result.push_span(Span::styled(
                span.content[start..end].to_owned(),
                span.style,
            ));
        }
        index += len;
        if index >= range.end {
            break;
        }
    }
    result
}

/// Fits a styled line without splitting attached marks from their base.
pub fn ellipsize_line(line: &Line<'_>, width: usize) -> Line<'static> {
    if line_width(line) <= width {
        return line_slice(line, 0..usize::MAX);
    }
    if width == 0 {
        return Line::default();
    }
    let text = plain(line);
    let budget = width - usize::from(width > 1);
    let mut used = 0;
    let end = grapheme_ends(&text)
        .take_while(|&(_, cells)| {
            used += cells;
            used <= budget
        })
        .last()
        .map_or(0, |(end, _)| end);
    let mut result = line_slice(line, 0..end);
    if width > 1 {
        result.push_span("…");
    }
    result
}

fn grapheme_ends(text: &str) -> impl Iterator<Item = (usize, usize)> {
    let offsets: Vec<_> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    cell_spans(text.chars())
        .into_iter()
        .map(move |(end, width)| (offsets[end], width))
}

/// Wrap at whitespace, keeping a following middle-dot separator with its
/// word. An oversized word folds at a release separator if possible.
pub fn wrap_text(line: &Line<'_>, width: usize) -> Vec<Line<'static>> {
    static WORD: LazyLock<regex::Regex> = LazyLock::new(|| {
        // Include the middle dot only if whitespace (or end) follows it.
        regex::Regex::new(r"\S+(?: ·)*").expect("static wrap pattern")
    });
    let text = plain(line);
    let width = width.max(1);
    let mut result = Vec::new();
    let mut origin = 0;
    for paragraph in text.split('\n') {
        let mut current: Option<(usize, usize)> = None;
        let mut emitted = false;
        let mut emit = |start, end| {
            result.push(line_slice(line, origin + start..origin + end));
            emitted = true;
        };
        let mut cursor = 0;
        while let Some(word) = WORD.find_at(paragraph, cursor) {
            let mut start = word.start();
            let mut end = word.end();
            if word.as_str().ends_with(" ·")
                && paragraph[end..].starts_with(|c: char| !c.is_whitespace())
            {
                end -= " ·".len();
            }
            cursor = end;
            if let Some((left, _)) = current
                && cell_len(&paragraph[left..end]) <= width
            {
                current = Some((left, end));
                continue;
            }
            if let Some((left, right)) = current.take() {
                emit(left, right);
            }
            // Measure the oversized word once, rather than rescanning the
            // remaining suffix at every cut.
            let word = &paragraph[start..end];
            if cell_len(word) > width {
                let spans: Vec<_> = grapheme_ends(word).collect();
                let mut left = 0;
                while left < spans.len() {
                    let mut used = 0;
                    let mut right = left;
                    let mut separator = None;
                    for (index, &(next, cells)) in spans.iter().enumerate().skip(left) {
                        if index > left && used + cells > width {
                            break;
                        }
                        used += cells;
                        right = index + 1;
                        if word[..next].ends_with(['.', '-', '_']) {
                            separator = Some(right);
                        }
                    }
                    let from = if left == 0 { 0 } else { spans[left - 1].0 };
                    if right == spans.len() {
                        current = Some((start + from, end));
                        break;
                    }
                    left = separator.unwrap_or(right);
                    emit(start + from, start + spans[left - 1].0);
                }
                start = end;
            }
            if start != end {
                current = Some((start, end));
            }
        }
        if let Some((left, right)) = current {
            emit(left, right);
        }
        if !emitted {
            result.push(Line::default().style(line.style));
        }
        origin += paragraph.len() + 1;
    }
    result
}

pub fn hanging_indent(lead: &Line<'_>, body: &Line<'_>, width: usize) -> Vec<Line<'static>> {
    let indent = line_width(lead);
    wrap_text(body, width.saturating_sub(indent))
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            let head = if i == 0 {
                line_slice(lead, 0..usize::MAX)
            } else {
                Line::raw(" ".repeat(indent))
            };
            // An output line has just one base style. Keep the two source
            // styles scoped to their own spans when combining them.
            let spans = [head, line].into_iter().flat_map(|part| {
                part.spans.into_iter().map(move |mut span| {
                    span.style = part.style.patch(span.style);
                    span
                })
            });
            Line::from_iter(spans)
        })
        .collect()
}

pub fn dialog_width(screen: usize) -> usize {
    if screen >= TuiWidth::DIALOG {
        TuiWidth::DIALOG_CELLS
    } else {
        screen.saturating_sub(2).max(TuiWidth::DIALOG_CHROME + 20)
    }
}

/// Canonical quality labels are ASCII, separated by a single space.
pub(super) fn quality_width(labels: &QualityLabels) -> usize {
    labels
        .values()
        .map(|label| label.len() + 1)
        .sum::<usize>()
        .saturating_sub(1)
}

fn shown_quality(
    labels: &QualityLabels,
    width: usize,
) -> (Vec<(&'static str, &'static str)>, bool) {
    let mut used = quality_width(labels);
    let mut labels: Vec<_> = QUALITY_ROLES
        .into_iter()
        .filter_map(|role| labels.get(role).map(|&label| (role, label)))
        .collect();
    if used <= width {
        return (labels, false);
    }
    while used + 2 > width {
        let Some((_, label)) = labels.pop() else {
            break;
        };
        used = used.saturating_sub(label.len() + 1);
    }
    (labels, true)
}

pub(super) fn protocol_text(protocol: ReleaseProtocol) -> (&'static str, Style) {
    let style = match protocol {
        ReleaseProtocol::Torrent => Style::new().fg(Color::Cyan),
        ReleaseProtocol::Usenet => ACCENT,
        ReleaseProtocol::Unknown => WARNING,
    };
    (protocol.as_str(), style)
}

pub(super) fn size_total(releases: &[&Release]) -> (String, bool) {
    let mut known = num_bigint::BigUint::ZERO;
    let mut unknown = false;
    for release in releases {
        if let Some(bytes) = &release.size_bytes {
            known += bytes.as_biguint();
        } else {
            unknown = true;
        }
    }
    (size(&known, false), unknown)
}

pub fn seed_style(seeders: Option<&Magnitude>) -> Style {
    match seeders.map(seed_tier) {
        Some(SeedTier::Strong) => SUCCESS.patch(BOLD),
        Some(SeedTier::Healthy) => SUCCESS,
        Some(SeedTier::Weak) => WARNING,
        None => MUTED,
    }
}

pub fn release_meta(release: &Release) -> Line<'static> {
    let mut line = Line::raw(format!("{} · ", human_size(release.size_bytes.as_ref())));
    let seeders = release.seeders.as_ref().map_or_else(
        || Span::styled("?", MUTED),
        |seeders| Span::styled(grouped(seeders), seed_style(Some(seeders))),
    );
    line.push_span(seeders);
    line.push_span(" seeders · ");
    if release.protocol == ReleaseProtocol::Torrent
        && let Some(leechers) = &release.leechers
    {
        line.push_span(format!("{} leechers · ", grouped(leechers)));
    }
    let (word, style) = protocol_text(release.protocol);
    line.push_span(Span::styled(word, style));
    line.push_span(format!(" · {}", terminal_text(&release.indexer)));
    line
}

pub fn suspect_warning(suspect: &Suspicion) -> Line<'static> {
    Line::styled(
        format!(
            "{SUSPECT_GLYPH} suspect — {} · likely fake",
            terminal_text(&suspect.describe())
        ),
        ERROR,
    )
}

pub fn dialog_summary(releases: &[&Release], in_library: usize, suspect: usize) -> Line<'static> {
    let count = releases.len();
    let mut line = Line::from(Span::styled(
        format!("{count} release{}", if count == 1 { "" } else { "s" }),
        MUTED,
    ));
    let (total, unknown) = size_total(releases);
    if !unknown {
        line.push_span(Span::styled(format!(" · {total}"), MUTED));
    }
    if in_library > 0 {
        line.push_span(Span::styled(" · ", MUTED));
        line.push_span(Span::styled(format!("{in_library} owned"), WARNING));
    }
    if let Some(seeders) = seeders_span(releases) {
        line.push_span(Span::styled(format!(" · seeders {seeders}"), MUTED));
    }
    if suspect > 0 {
        line.push_span(Span::styled(format!(" · {suspect} suspect"), ERROR));
    }
    line
}

pub fn release_quality(title: &str) -> Line<'static> {
    quality_cell(title, usize::MAX)
}

pub fn quality_cell(title: &str, width: usize) -> Line<'static> {
    quality_from_labels(&quality_labels(title), width)
}

pub(super) fn quality_from_labels(labels: &QualityLabels, width: usize) -> Line<'static> {
    let (labels, cut) = shown_quality(labels, width);
    let mut line = Line::default();
    for (_, label) in labels {
        if !line.spans.is_empty() {
            line.push_span(" ");
        }
        let style = match label {
            "2160p" | "1080p" | "720p" | "SD" => BOLD.fg(Color::Cyan),
            "CAM/TS" => BOLD.fg(Color::Red),
            "DV" | "HDR" | "HDR10+" => ACCENT,
            "DV P5" => WARNING,
            _ => Style::default(),
        };
        line.push_span(Span::styled(label, style));
    }
    if cut {
        line.push_span(if line.spans.is_empty() { "…" } else { " …" });
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hanging_indent_keeps_warning_color_and_key_weight_on_their_own_text() {
        let lead = Line::styled("d  ", BOLD);
        let warning = Line::styled("danger beyond retry", WARNING);
        let wrapped = hanging_indent(&lead, &warning, 10);
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 3));
        for (y, line) in wrapped.iter().enumerate() {
            draw_line(&mut buf, Rect::new(0, y as u16, 10, 1), line, false);
        }

        assert_eq!(buf[(0, 0)].symbol(), "d");
        assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(buf[(0, 0)].fg, Color::Reset);
        for (y, first) in ["d", "b", "r"].into_iter().enumerate() {
            let cell = &buf[(3, y as u16)];
            assert_eq!(cell.symbol(), first);
            assert_eq!(Some(cell.fg), WARNING.fg);
            assert!(!cell.modifier.contains(Modifier::BOLD));
        }
        assert_eq!(buf[(0, 1)].fg, Color::Reset);
        assert_eq!(buf[(0, 1)].symbol(), " ");
    }
}
