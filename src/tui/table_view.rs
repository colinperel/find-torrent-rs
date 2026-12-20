//! The aligned results table. The controller owns identities, cursor and picks.

#[cfg(test)]
mod tests;

use super::presentation::{
    ACCENT, BOLD, ColumnLayout, ERROR, GRABBED_GLYPH, LIB_GLYPH, MUTED, NOT_GRABBABLE_GLYPH,
    REVERSED, SELECTED_GLYPH, SUCCESS, SUSPECT_GLYPH, TuiWidth, WARNING, color_style, draw_line,
    ellipsize_line, line_width, protocol_text, quality_from_labels, quality_width, seed_style,
    sort_header,
};
use super::state::{ListingAnalysis, ResultRow};
use crate::{
    formatting::{cell_len, compact_size, ellipsize, grouped, human_age, terminal_text},
    models::{Release, ReleaseProtocol, SortOrder},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use time::UtcDateTime;

#[derive(Clone, Copy)]
pub struct TableRow<'a> {
    pub release: &'a Release,
    pub analysis: &'a ListingAnalysis,
    pub position: usize,
    pub picked: bool,
    pub grabbed: bool,
    pub suspect: bool,
    pub in_library: bool,
    pub group: GroupBadge,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupBadge {
    #[default]
    None,
    Alternate,
    Head {
        size: usize,
        season: bool,
        extras: bool,
        expanded: bool,
        folded_picks: usize,
    },
}

impl From<&ResultRow> for GroupBadge {
    fn from(row: &ResultRow) -> Self {
        if row.group_size < 2 {
            Self::None
        } else if row.alternate_number > 0 {
            Self::Alternate
        } else {
            Self::Head {
                size: row.group_size,
                season: row.season.is_some(),
                extras: row.group_extras,
                expanded: row.expanded,
                folded_picks: row.folded_picks,
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct TableView<'a> {
    pub rows: &'a [TableRow<'a>],
    pub now: UtcDateTime,
    pub show_protocol: bool,
    pub show_library: bool,
    pub library_pending: bool,
    pub settled: bool,
    /// Only while waiting for the first indexer (not during name resolution).
    pub skeleton: bool,
    pub sort_order: Option<SortOrder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Columns {
    pub layout: ColumnLayout,
    pub quality: usize,
    pub indexer: usize,
}

const QUALITY_HEADER: &str = "Quality";
const INDEXER_HEADER: &str = "Indexer";

impl TableView<'_> {
    /// Streaming widths are fixed at their baseline until the search settles.
    pub fn columns(&self, width: usize) -> Columns {
        let mut layout = ColumnLayout::for_width(width, self.show_protocol, self.show_library);
        let mut quality = TuiWidth::QUALITY_CELLS;
        let mut indexer = TuiWidth::INDEXER_CELLS;
        if self.settled && !self.rows.is_empty() && width > TuiWidth::QUALITY && layout.show_indexer
        {
            // Reserve room for sort arrows even on unsorted columns. Return
            // unused metadata space to Title before fitting any row.
            let wanted_indexer = self
                .rows
                .iter()
                .map(|row| cell_len(&terminal_text(&row.release.indexer)))
                .max()
                .unwrap_or_default()
                .clamp(INDEXER_HEADER.len() + 1, TuiWidth::INDEXER_MAX_CELLS);
            let title_min = if layout.show_quality {
                TuiWidth::QUALITY_TITLE_MIN
            } else {
                TuiWidth::TITLE_FLOOR
            };
            let mut spare = layout.title - title_min + indexer;
            if layout.show_quality {
                // As before, grow Quality before Indexer, without taking
                // Indexer's baseline when its contents need that much.
                spare += quality;
                let limit = spare - indexer.min(wanted_indexer);
                quality = self
                    .rows
                    .iter()
                    .map(|row| quality_width(row.analysis.facts.labels()))
                    .max()
                    .unwrap_or_default()
                    .clamp(
                        QUALITY_HEADER.len() + 1,
                        limit.min(TuiWidth::QUALITY_MAX_CELLS),
                    );
                spare -= quality;
            }
            indexer = spare.min(wanted_indexer);
            layout.title = title_min + spare - indexer;
        }
        Columns {
            layout,
            quality,
            indexer,
        }
    }
}

fn row_title(row: &TableRow<'_>, columns: Columns, gutter: usize) -> Line<'static> {
    let badge = match row.group {
        GroupBadge::None => String::new(),
        GroupBadge::Alternate => "↳".to_owned(),
        GroupBadge::Head {
            size,
            expanded,
            extras,
            ..
        } => {
            format!(
                "{}{size}{}",
                if expanded { '▾' } else { '▸' },
                if extras && !expanded { "+E" } else { "" }
            )
        }
    };
    let picks = match row.group {
        GroupBadge::Head {
            season: true,
            folded_picks: n,
            ..
        } if n > 0 => format!(" [{n} pack{} picked]", if n == 1 { "" } else { "s" }),
        GroupBadge::Head {
            folded_picks: 1, ..
        } => " [1 version picked]".into(),
        GroupBadge::Head {
            folded_picks: n, ..
        } if n > 0 => format!(" [{n} versions picked]"),
        _ => String::new(),
    };
    let style = if !row.release.can_grab() {
        MUTED
    } else if row.picked {
        ACCENT
    } else if row.suspect {
        ERROR
    } else {
        Style::default()
    };
    // The query is not the release name. Keep the identity on every row,
    // even when all the indexers returned the same movie or show.
    let mut text = row.analysis.display.cell(
        "",
        columns
            .layout
            .title
            .saturating_sub(gutter + cell_len(&picks))
            .max(1),
        style,
        columns
            .layout
            .show_quality
            .then_some((row.analysis.facts.labels(), columns.quality)),
        true,
    );
    if gutter > 0 {
        text.spans
            .insert(0, Span::styled(format!("{badge:<gutter$}"), BOLD));
    }
    if !picks.is_empty() {
        text.push_span(Span::styled(picks, ACCENT.patch(BOLD)));
    }
    text
}

fn mark(row: &TableRow<'_>) -> Span<'static> {
    let (glyph, style) = if !row.release.can_grab() && !row.suspect {
        (NOT_GRABBABLE_GLYPH, MUTED)
    } else if !row.release.can_grab() {
        (SUSPECT_GLYPH, ERROR.patch(BOLD))
    } else if row.picked {
        (SELECTED_GLYPH, ACCENT)
    } else if row.grabbed {
        (GRABBED_GLYPH, SUCCESS)
    } else if row.suspect {
        (SUSPECT_GLYPH, ERROR.patch(BOLD))
    } else {
        ("", Style::default())
    };
    Span::styled(glyph, style)
}

/// Cell content plus its width and alignment. Gaps are part of the budget.
struct Cell(Line<'static>, usize, Alignment);
#[derive(Clone, Copy)]
enum Alignment {
    Flush,
    Left,
    Right,
}

impl Cell {
    fn left(line: Line<'static>, width: usize) -> Self {
        Self(line, width + 1, Alignment::Left)
    }
    fn right(line: Line<'static>, width: usize) -> Self {
        Self(line, width + 1, Alignment::Right)
    }
    fn flush(line: Line<'static>) -> Self {
        Self(line, 1, Alignment::Flush)
    }
    fn add_to(self, row: &mut Line<'static>) {
        let Self(line, width, align) = self;
        let content = width - usize::from(matches!(align, Alignment::Left));
        let cropped = if line_width(&line) > content {
            ellipsize_line(&line, content)
        } else {
            line
        };
        let gap = width - line_width(&cropped).min(width);
        let before = match align {
            Alignment::Flush => 0,
            Alignment::Left => 1,
            Alignment::Right => gap,
        };
        row.push_span(" ".repeat(before));
        for mut span in cropped.spans {
            span.style = cropped.style.patch(span.style);
            row.push_span(span);
        }
        row.push_span(" ".repeat(gap.saturating_sub(before)));
    }
}

struct TableColumns {
    columns: Columns,
    protocol: bool,
    library: bool,
    sort: Option<SortOrder>,
    title_width: usize,
    gutter: usize,
}

impl TableColumns {
    fn header(&self) -> Line<'static> {
        let layout = self.columns.layout;
        let label = |text, key| {
            let mut line = Line::raw(text);
            if let Some((col, glyph)) = self.sort.and_then(sort_header)
                && key == col
            {
                line.push_span(Span::styled(glyph, BOLD));
            }
            line
        };
        let mut line = Line::default().style(BOLD.add_modifier(Modifier::UNDERLINED));
        Cell::right(Line::raw("#"), 3).add_to(&mut line);
        Cell::left(Line::default(), 1).add_to(&mut line);
        if self.library {
            Cell::flush(Line::raw(LIB_GLYPH)).add_to(&mut line);
        }
        let mut title = label("Title", "title");
        title.spans.insert(0, Span::raw(" ".repeat(self.gutter)));
        Cell::left(title, self.title_width).add_to(&mut line);
        let quality = if layout.show_quality {
            label(QUALITY_HEADER, "quality")
        } else {
            // The composite quality order isn't a resolution sort.
            Line::raw("Res")
        };
        Cell::left(quality, self.quality_width()).add_to(&mut line);
        if layout.show_indexer {
            Cell::left(label(INDEXER_HEADER, "indexer"), self.columns.indexer).add_to(&mut line);
        }
        if self.protocol {
            Cell::left(
                Line::raw(if layout.proto_word { "Proto" } else { "P" }),
                self.protocol_width(),
            )
            .add_to(&mut line);
        }
        Cell::right(label("Seed", "seed"), TuiWidth::SEED_CELLS).add_to(&mut line);
        if layout.show_leech {
            Cell::right(Line::raw("Leech"), TuiWidth::SEED_CELLS).add_to(&mut line);
        }
        Cell::right(label("Size", "size"), TuiWidth::SIZE_CELLS).add_to(&mut line);
        if layout.show_age {
            Cell::right(label("Age", "age"), TuiWidth::AGE_CELLS).add_to(&mut line);
        }
        line
    }

    fn protocol_width(&self) -> usize {
        if self.columns.layout.proto_word { 7 } else { 1 }
    }
    fn quality_width(&self) -> usize {
        if self.columns.layout.show_quality {
            self.columns.quality
        } else {
            TuiWidth::RES_CELLS
        }
    }

    fn row(
        &self,
        data: &TableRow<'_>,
        title: Line<'static>,
        pending: bool,
        now: UtcDateTime,
    ) -> Line<'static> {
        let layout = self.columns.layout;
        let release = data.release;
        let grabbable = release.can_grab();
        let muted = if grabbable { Style::default() } else { MUTED };
        let mut line = Line::default();
        Cell::right(Line::styled(data.position.to_string(), MUTED), 3).add_to(&mut line);
        Cell::left(Line::from(mark(data)), 1).add_to(&mut line);
        if self.library {
            let badge = if pending {
                Line::styled("…", MUTED)
            } else if data.in_library {
                Line::styled(LIB_GLYPH, WARNING)
            } else {
                Line::default()
            };
            Cell::flush(badge).add_to(&mut line);
        }
        Cell::left(title, self.title_width).add_to(&mut line);
        let quality = if layout.show_quality {
            let mut quality =
                quality_from_labels(data.analysis.facts.labels(), self.columns.quality);
            if !grabbable {
                for span in &mut quality.spans {
                    span.style = MUTED;
                }
            }
            quality
        } else if let Some(label) = data.analysis.display.resolution.clone() {
            let style = if !grabbable {
                MUTED
            } else if label == "CAM" {
                ERROR.patch(BOLD)
            } else {
                BOLD.fg(Color::Cyan)
            };
            Line::styled(label, style)
        } else {
            Line::styled("—", MUTED)
        };
        Cell::left(quality, self.quality_width()).add_to(&mut line);
        if layout.show_indexer {
            let name = ellipsize(&terminal_text(&release.indexer), self.columns.indexer);
            Cell::left(Line::styled(name, MUTED), self.columns.indexer).add_to(&mut line);
        }
        if self.protocol {
            let (word, style) = protocol_text(release.protocol);
            Cell::left(
                Line::styled(if layout.proto_word { word } else { &word[..1] }, style),
                self.protocol_width(),
            )
            .add_to(&mut line);
        }
        let count = match (release.protocol, release.seeders.as_ref()) {
            (ReleaseProtocol::Usenet, _) => Line::styled("–", MUTED),
            (ReleaseProtocol::Torrent, Some(count)) => Line::styled(
                grouped(count),
                if grabbable {
                    seed_style(Some(count))
                } else {
                    MUTED
                },
            ),
            _ => Line::styled("?", MUTED),
        };
        Cell::right(count, TuiWidth::SEED_CELLS).add_to(&mut line);
        if layout.show_leech {
            let leech = match (release.protocol, release.leechers.as_ref()) {
                (ReleaseProtocol::Usenet, _) => Line::styled("–", MUTED),
                (_, Some(count)) => Line::styled(grouped(count), muted),
                _ => Line::styled("?", MUTED),
            };
            Cell::right(leech, TuiWidth::SEED_CELLS).add_to(&mut line);
        }
        Cell::right(
            Line::styled(compact_size(release.size_bytes.as_ref()), muted),
            TuiWidth::SIZE_CELLS,
        )
        .add_to(&mut line);
        if layout.show_age {
            Cell::right(
                Line::styled(human_age(release.published, now), MUTED),
                TuiWidth::AGE_CELLS,
            )
            .add_to(&mut line);
        }
        line
    }

    fn skeleton(&self, index: usize) -> Line<'static> {
        let layout = self.columns.layout;
        let title = [100, 72, 88, 60, 80, 50, 74, 64];
        let indexer = [100, 72, 100, 80, 94, 65, 94, 86];
        let filler = |n| Line::styled("-".repeat(n), MUTED);
        let mut line = Line::default();
        Cell::right(Line::default(), 3).add_to(&mut line);
        Cell::left(Line::default(), 1).add_to(&mut line);
        if self.library {
            Cell::flush(Line::styled("·", MUTED)).add_to(&mut line);
        }
        Cell::left(
            filler((layout.title * title[index] / 100).max(8)),
            self.title_width,
        )
        .add_to(&mut line);
        Cell::left(
            filler(if layout.show_quality { 11 } else { 4 }),
            self.quality_width(),
        )
        .add_to(&mut line);
        if layout.show_indexer {
            Cell::left(
                filler((TuiWidth::INDEXER_CELLS * indexer[index] / 100).max(4)),
                self.columns.indexer,
            )
            .add_to(&mut line);
        }
        if self.protocol {
            Cell::left(
                filler(if layout.proto_word { 4 } else { 1 }),
                self.protocol_width(),
            )
            .add_to(&mut line);
        }
        Cell::right(filler(3), TuiWidth::SEED_CELLS).add_to(&mut line);
        if layout.show_leech {
            Cell::right(filler(2), TuiWidth::SEED_CELLS).add_to(&mut line);
        }
        Cell::right(filler(4), TuiWidth::SIZE_CELLS).add_to(&mut line);
        if layout.show_age {
            Cell::right(filler(2), TuiWidth::AGE_CELLS).add_to(&mut line);
        }
        line
    }
}

/// A width-specific snapshot of cell text, not a copy of session state.
/// Replace it on row/mark/column changes; reuse for cursor, scrolling, focus
/// and status-only paints. A different height does not require preparation.
pub struct PreparedTable {
    header: Line<'static>,
    rows: Vec<Line<'static>>,
    skeleton: bool,
}

impl TableView<'_> {
    pub fn prepare(self, width: usize) -> PreparedTable {
        let mut columns = self.columns(width);
        // One outlier must not push quality out of easy scanning range.
        // Reserve the same badge gutter for every row, not just the viewport.
        let gutter = self
            .rows
            .iter()
            .filter_map(|row| match row.group {
                GroupBadge::Head { size, extras, .. } => {
                    Some(size.max(1).ilog10() as usize + 3 + 2 * usize::from(extras))
                }
                GroupBadge::Alternate => Some(3),
                GroupBadge::None => None,
            })
            .max()
            .unwrap_or_default();
        columns.layout.title = columns.layout.title.min(TuiWidth::TITLE_MAX);
        let titles: Vec<_> = self
            .rows
            .iter()
            .map(|row| row_title(row, columns, gutter))
            .collect();
        let measured =
            titles.iter().map(line_width).max().unwrap_or_default().max(
                gutter + "Title".len() + usize::from(self.sort_order == Some(SortOrder::Title)),
            );
        // Measure the entire prepared set, never just the viewport. Wide
        // streaming tables keep their fixed baseline until the final reply.
        let fit_title = !self.rows.is_empty() && (self.settled || width <= TuiWidth::QUALITY);
        let table = TableColumns {
            columns,
            protocol: self.show_protocol,
            library: self.show_library,
            sort: self.sort_order,
            gutter,
            title_width: if fit_title {
                columns.layout.title.min(measured)
            } else {
                columns.layout.title
            },
        };
        let skeleton = self.rows.is_empty() && self.skeleton;
        let rows = if skeleton {
            (0..8).map(|index| table.skeleton(index)).collect()
        } else {
            self.rows
                .iter()
                .zip(titles)
                .map(|(row, title)| table.row(row, title, self.library_pending, self.now))
                .collect()
        };
        PreparedTable {
            header: table.header(),
            rows,
            skeleton,
        }
    }
}

impl PreparedTable {
    pub(super) fn draw(
        &self,
        buf: &mut Buffer,
        area: Rect,
        cursor: Option<usize>,
        offset: usize,
        focused: bool,
        no_color: bool,
    ) {
        if area.is_empty() {
            return;
        }
        let body = Rect::new(area.x, area.y + 1, area.width, area.height - 1);
        let visible = usize::from(body.height);
        let offset = offset.min(self.rows.len().saturating_sub(visible));
        // The last column is right padding, never painted: no row's cell
        // and no scrollbar, so the columns stay put whether or not the
        // rows overflow.
        let row_area = |y| Rect::new(area.x, y, area.width.saturating_sub(1), 1);
        draw_line(buf, row_area(area.y), &self.header, no_color);
        for (i, row) in self.rows.iter().skip(offset).take(visible).enumerate() {
            let rect = row_area(body.y + i as u16);
            if !self.skeleton && cursor == Some(offset + i) {
                let mut line = row.clone();
                if focused && no_color {
                    let cursor = color_style(BOLD.patch(REVERSED), true);
                    buf.set_style(rect, cursor);
                    line.style = cursor;
                    for span in &mut line.spans {
                        span.style = Style::default();
                    }
                } else if focused {
                    let cursor = BOLD.bg(Color::DarkGray).fg(Color::White);
                    buf.set_style(rect, cursor);
                    line.style = cursor;
                    for span in &mut line.spans {
                        if span.style.fg == Some(Color::DarkGray) {
                            span.style.fg = Some(Color::Gray);
                        }
                        span.style = span.style.bg(Color::DarkGray).add_modifier(Modifier::BOLD);
                    }
                } else {
                    let cursor = color_style(BOLD, no_color);
                    buf.set_style(rect, cursor);
                    line.style = cursor;
                }
                draw_line(buf, rect, &line, no_color);
            } else {
                draw_line(buf, rect, row, no_color);
            }
        }
    }
}
