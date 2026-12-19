//! Ratatui composition for the main screen and its filter controls.

use super::{
    DEFAULT_FILTER_BAR_ROWS, LayoutInputs, ScreenLayout, compute_layout, status_rows_needed,
};
use crate::formatting::{cell_len, cell_spans, printable, terminal_text};
use crate::tui::{
    footer::{Hint, fit},
    lines::splash_logo,
    presentation::{
        ACCENT, BOLD, ERROR, MUTED, REVERSED, TuiWidth, color_style, draw_line, ellipsize_line,
        key_hints, line_width, scrollbar, wrap_text,
    },
    table_view::PreparedTable,
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear},
};
use std::borrow::Cow;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum ControlId {
    Categories,
    Indexer,
    Protocol,
    Sort,
    Kind,
    Resolution,
    MinSeeders,
    MaxSize,
    TitleContains,
    HideLibrary,
    EnglishOnly,
    HideSuspect,
}
impl ControlId {
    /// Visual and Tab order across the SEARCH and REFINE sections.
    pub const ALL: [Self; 12] = [
        Self::Categories,
        Self::Indexer,
        Self::Protocol,
        Self::Sort,
        Self::Kind,
        Self::Resolution,
        Self::MinSeeders,
        Self::MaxSize,
        Self::TitleContains,
        Self::HideLibrary,
        Self::EnglishOnly,
        Self::HideSuspect,
    ];

    pub fn is_checkbox(self) -> bool {
        matches!(
            self,
            Self::HideLibrary | Self::EnglishOnly | Self::HideSuspect
        )
    }

    fn row(self) -> u16 {
        match self {
            Self::Categories | Self::Indexer => 1,
            Self::Protocol | Self::Sort | Self::Kind => 3,
            Self::Resolution | Self::MinSeeders | Self::MaxSize => 4,
            Self::TitleContains | Self::HideLibrary | Self::EnglishOnly | Self::HideSuspect => 5,
        }
    }

    fn label(self, compact: bool) -> &'static str {
        match self {
            Self::Categories if compact => "cats ",
            Self::Protocol if compact => "proto ",
            Self::Categories => "categories ",
            Self::Indexer => "indexer ",
            Self::Protocol => "protocol ",
            Self::Sort => "sort ",
            Self::Kind => "kind ",
            Self::Resolution => "res ",
            Self::MinSeeders => "seed ≥ ",
            Self::MaxSize => "size ≤ ",
            Self::TitleContains => "title ",
            Self::HideLibrary | Self::EnglishOnly | Self::HideSuspect => "",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Query,
    Control(ControlId),
    Results,
    Pane,
    Details,
    Status,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct Input<'a> {
    pub value: &'a str,
    pub placeholder: &'a str,
    /// Byte offset into `value` on a UTF-8 boundary, not a display cell.
    pub cursor: usize,
    /// Selected value byte range (both ends on UTF-8 boundaries).
    pub selection: Option<(usize, usize)>,
    pub invalid: bool,
}
#[derive(Debug, Clone)]
pub enum Control<'a> {
    Input(Input<'a>),
    Select(Cow<'a, str>),
    Checkbox { checked: bool, label: &'static str },
}
#[derive(Debug, Clone)]
pub struct Controls<'a> {
    pub fields: [Control<'a>; ControlId::ALL.len()],
    pub network_hint: bool,
}
#[derive(Debug, Clone, Copy)]
pub struct Dropdown<'a> {
    pub control: ControlId,
    pub options: &'a [String],
    pub selected: usize,
    pub offset: usize,
}
#[derive(Clone, Copy)]
pub enum Body<'a> {
    Pane(&'a [Line<'a>]),
    Table {
        table: &'a PreparedTable,
        cursor: Option<usize>,
        offset: usize,
    },
}

pub struct View<'a> {
    pub splash: bool,
    pub query: Input<'a>,
    pub controls: Option<&'a Controls<'a>>,
    pub dropdown: Option<Dropdown<'a>>,
    pub focus: Focus,
    pub body: Body<'a>,
    pub header: Line<'a>,
    pub chips: Line<'a>,
    pub show_status: Line<'a>,
    pub summary: Line<'a>,
    pub selection: Line<'a>,
    /// Pre-wrapped at `area.width - 2`. Empty hides the region.
    pub status: &'a [Line<'a>],
    pub details: &'a [Line<'a>],
    pub status_offset: usize,
    pub details_offset: usize,
    /// Reserve at least six rows even if the currently drawn line just fits.
    pub status_tall: bool,
    pub hints: &'a [Hint<'a>],
    pub no_color: bool,
    /// Modal overlays retain underlying focus styling but hide its caret.
    pub covered: bool,
}

impl View<'_> {
    pub fn measure(&self, area: Rect) -> ScreenLayout {
        fn shown(line: &Line<'_>) -> bool {
            line.spans.iter().any(|span| !span.content.is_empty())
        }
        let inputs = LayoutInputs {
            height: usize::from(area.height),
            splash: self.splash,
            filter_bar_open: self.controls.is_some(),
            has_filter_chips: shown(&self.chips),
            has_show_status: shown(&self.show_status),
            show_selection: shown(&self.selection),
            details_requested: !self.details.is_empty(),
            details_rows: self.details.len() + 1,
            status_rows_needed: status_rows_needed(self.status.len(), self.status_tall),
            ..LayoutInputs::default()
        };
        let plan = compute_layout(inputs);
        let cap = compute_layout(LayoutInputs {
            details_requested: false,
            ..inputs
        })
        .default_body_rows;
        let mut remaining = area;
        let footer = take_bottom(&mut remaining, 1);
        let header = take_top(&mut remaining, 1);
        let query = take_top(&mut remaining, 1);
        let chips = take_top(&mut remaining, usize::from(plan.filter_chips_visible));
        let controls = take_top(
            &mut remaining,
            if inputs.filter_bar_open {
                DEFAULT_FILTER_BAR_ROWS
            } else {
                0
            },
        );
        let show_status = take_top(&mut remaining, usize::from(plan.show_status_visible));
        let summary = take_top(&mut remaining, usize::from(!self.splash));
        let status = take_bottom(&mut remaining, plan.status_rows);
        let selection = take_bottom(
            &mut remaining,
            if inputs.show_selection {
                plan.selection_rows
            } else {
                0
            },
        );
        let details = take_bottom(&mut remaining, plan.details_rows);
        let overflow = |lines: &[Line<'_>], rect: Rect| {
            if rect.height >= 2 {
                lines.len().saturating_sub(usize::from(rect.height - 1))
            } else {
                0
            }
        };
        let dropdown = self.dropdown.map_or_else(Rect::default, |select| {
            dropdown_rect(area, controls, select, self.focus)
        });
        ScreenLayout {
            header,
            query,
            chips,
            controls,
            show_status,
            summary,
            body: remaining,
            details,
            selection,
            status,
            footer,
            dropdown,
            dropdown_rows: usize::from(dropdown.height.saturating_sub(2)),
            default_body_rows: cap,
            table_body_rows: usize::from(remaining.height.saturating_sub(1)),
            details_max_scroll: overflow(self.details, details),
            status_max_scroll: overflow(self.status, status),
        }
    }
}

fn take_top(available: &mut Rect, rows: usize) -> Rect {
    let rows = rows.min(usize::from(available.height)) as u16;
    let area = Rect {
        height: rows,
        ..*available
    };
    available.y += rows;
    available.height -= rows;
    area
}
fn take_bottom(available: &mut Rect, rows: usize) -> Rect {
    let rows = rows.min(usize::from(available.height)) as u16;
    available.height -= rows;
    Rect {
        y: available.bottom(),
        height: rows,
        ..*available
    }
}
fn inset(area: Rect, left: u16, right: u16) -> Rect {
    Rect {
        x: area.x + area.width.min(left),
        width: area.width.saturating_sub(left + right),
        ..area
    }
}
fn controls_scroll(area_height: u16, focus: Focus) -> u16 {
    let total = DEFAULT_FILTER_BAR_ROWS as u16;
    if area_height == 0 || area_height >= total {
        return 0;
    }
    let Focus::Control(id) = focus else {
        return 0;
    };
    let row = id.row();
    let max_offset = total.saturating_sub(area_height);
    if row >= area_height {
        (row + 1 - area_height).min(max_offset)
    } else {
        0
    }
}

fn control_rect(area: Rect, id: ControlId, scroll: u16) -> Rect {
    use ControlId::*;
    let Some(row) = id
        .row()
        .checked_sub(scroll)
        .filter(|&row| row < area.height)
    else {
        return Rect::default();
    };
    // Share column boundaries across rows, including the one-cell gutters.
    // Below the floor, give the checkboxes more of the title row.
    let compact = usize::from(area.width) < TuiWidth::FLOOR;
    let (start, end) = match id {
        Categories => (0, 50),
        Indexer => (50, 100),
        Protocol | Resolution => (0, 35),
        Sort | MinSeeders => (35, 67),
        Kind | MaxSize => (67, 100),
        TitleContains if compact => (0, 25),
        HideLibrary if compact => (25, 51),
        EnglishOnly if compact => (51, 72),
        HideSuspect if compact => (72, 100),
        TitleContains => (0, 35),
        HideLibrary => (35, 57),
        EnglishOnly => (57, 75),
        HideSuspect => (75, 100),
    };
    let edge = |pct: u32| (u32::from(area.width.saturating_sub(1)) * pct / 100) as u16;
    let (left, right) = (edge(start), edge(end));
    Rect::new(
        area.x + left + 1,
        area.y + row,
        right.saturating_sub(left + 1),
        1,
    )
}

fn one(buf: &mut Buffer, area: Rect, text: impl Into<Line<'static>>, no_color: bool) {
    draw_line(buf, area, &text.into(), no_color);
}

pub(crate) fn input_line(
    area: Rect,
    input: Input<'_>,
    focused: bool,
    style: Style,
) -> (Line<'static>, Option<Position>) {
    let before = if focused {
        input.value.get(..input.cursor).unwrap_or(input.value)
    } else {
        ""
    };
    let value: String = input
        .value
        .chars()
        .map(|c| if printable(c) { c } else { ' ' })
        .collect();
    let caret = if focused { before.chars().count() } else { 0 };
    let budget = usize::from(area.width);
    if input.value.is_empty() {
        return (
            Line::styled(terminal_text(input.placeholder), style.patch(MUTED)),
            (focused && budget > 0).then_some(Position::new(area.x, area.y)),
        );
    }
    let spans = cell_spans(value.chars());
    let before_count = spans.partition_point(|&(end, _)| end <= caret);
    let mut cells: usize = spans[..before_count].iter().map(|&(_, width)| width).sum();
    let mut start = 0;
    while start < before_count && cells >= budget {
        cells -= spans[start].1;
        start += 1;
    }
    let skip = if start == 0 { 0 } else { spans[start - 1].0 };
    let cursor = (focused && cells < budget).then(|| Position::new(area.x + cells as u16, area.y));
    let selected = input.selection.filter(|_| focused).and_then(|(a, b)| {
        let left = input.value.get(..a.min(b))?.chars().count();
        let right = input.value.get(..a.max(b))?.chars().count();
        let at = |i: usize| spans.partition_point(|&(end, _)| end <= i);
        let left = at(left).max(start);
        let right = at(right);
        (left < right).then_some((left, right))
    });
    let mut line = Line::default().style(style);
    if let Some((left, right)) = selected {
        let left = if left == 0 { 0 } else { spans[left - 1].0 };
        let right = spans[right - 1].0;
        let text: Vec<_> = value.chars().collect();
        let part = |range: std::ops::Range<usize>| text[range].iter().collect::<String>();
        let highlight = if style.add_modifier.contains(Modifier::REVERSED) {
            BOLD.remove_modifier(Modifier::REVERSED)
        } else {
            BOLD.patch(REVERSED)
        };
        line.push_span(part(skip..left));
        line.push_span(Span::styled(part(left..right), highlight));
        line.push_span(part(right..text.len()));
    } else {
        line.push_span(value.chars().skip(skip).collect::<String>());
    }
    (line, cursor)
}

fn controls(
    buf: &mut Buffer,
    area: Rect,
    controls: &Controls<'_>,
    focus: Focus,
    dropdown: bool,
    no_color: bool,
) -> Option<Position> {
    let scroll = controls_scroll(area.height, focus);
    let header_area = |row: u16| {
        let inner = inset(area, 1, 1);
        let Some(visual_row) = row.checked_sub(scroll) else {
            return Rect::default();
        };
        if visual_row < inner.height {
            Rect::new(inner.x, inner.y + visual_row, inner.width, 1)
        } else {
            Rect::default()
        }
    };
    let compact = usize::from(area.width) < TuiWidth::FLOOR;
    let mut search_header = Line::from(Span::styled("SEARCH", BOLD));
    if controls.network_hint {
        search_header.push_span(Span::styled(" · pending changes", ACCENT.patch(BOLD)));
    }
    search_header.push_span(Span::styled(" · Enter re-runs network search", MUTED));
    one(buf, header_area(0), search_header, no_color);
    let refine_header = Line::from(vec![
        Span::styled("REFINE", BOLD),
        Span::styled(" · live on current results", MUTED),
    ]);
    one(buf, header_area(2), refine_header, no_color);

    let mut cursor = None;
    for id in ControlId::ALL {
        let cell = control_rect(area, id, scroll);
        if cell.is_empty() {
            continue;
        }
        let focused = focus == Focus::Control(id) && !dropdown;
        let field = &controls.fields[id as usize];
        if let Control::Checkbox { checked, label } = *field {
            let bar = if focused { ACCENT } else { MUTED };
            let mark = if checked { "[x] " } else { "[ ] " };
            let text_style = if focused {
                BOLD.patch(REVERSED)
            } else {
                Style::default()
            };
            let mark_style = if focused {
                text_style
            } else if checked {
                ACCENT.patch(BOLD)
            } else {
                MUTED
            };
            let inner = if compact {
                cell
            } else {
                one(buf, cell, Line::styled("│", bar), no_color);
                inset(cell, 1, 0)
            };
            if !inner.is_empty() {
                let line = Line::from(vec![
                    Span::styled(mark, mark_style),
                    Span::styled(label, text_style),
                ]);
                let text = ellipsize_line(&line, usize::from(inner.width));
                draw_line(buf, inner, &text, no_color);
            }
            continue;
        }

        let label = id.label(compact);
        let label_width = cell_len(label) as u16;
        // Right-align the labels to the widest label in each column.
        let anchor = match id {
            ControlId::Protocol | ControlId::Resolution | ControlId::TitleContains => {
                ControlId::Categories
            }
            ControlId::Sort => ControlId::MinSeeders,
            ControlId::Kind => ControlId::MaxSize,
            _ => id,
        };
        let pad = if compact {
            0
        } else {
            (cell_len(anchor.label(false)) as u16).saturating_sub(label_width)
        };
        let label_style = if focused { BOLD.patch(REVERSED) } else { MUTED };
        one(
            buf,
            inset(cell, pad, 0),
            Line::styled(label, label_style),
            no_color,
        );
        let box_area = inset(cell, pad + label_width, 0);
        if box_area.width < 2 {
            continue;
        }
        let inner = inset(box_area, 1, 1);
        let invalid = matches!(field, Control::Input(input) if input.invalid);
        let left = if invalid {
            ERROR
        } else if focused {
            ACCENT
        } else {
            MUTED
        };
        let right = if invalid { ERROR } else { MUTED };
        let attr = if no_color && invalid {
            Style::new().add_modifier(Modifier::UNDERLINED)
        } else {
            Style::default()
        };
        let style = if focused && no_color {
            attr.patch(BOLD).patch(REVERSED)
        } else {
            attr
        };
        one(buf, box_area, Line::styled("│", left), no_color);
        one(
            buf,
            Rect {
                x: box_area.right() - 1,
                width: 1,
                ..box_area
            },
            Line::styled("│", right),
            no_color,
        );
        match field {
            Control::Input(input) => {
                let (line, caret) = super::input_line(inner, *input, focused, style);
                let line = if focused {
                    line
                } else {
                    ellipsize_line(&line, usize::from(inner.width))
                };
                draw_line(buf, inner, &line, no_color);
                cursor = cursor.or(caret);
            }
            Control::Select(value) if !inner.is_empty() => {
                let label = Line::styled(terminal_text(value), style);
                // SelectCurrent reserves the arrow cell and its left padding.
                let label_area = inset(inner, 0, 2);
                let text = ellipsize_line(&label, usize::from(label_area.width));
                draw_line(buf, label_area, &text, no_color);
                one(
                    buf,
                    Rect {
                        x: inner.right() - 1,
                        width: 1,
                        ..inner
                    },
                    Line::styled("▼", style),
                    no_color,
                );
            }
            Control::Select(_) | Control::Checkbox { .. } => {}
        }
    }
    cursor
}

fn rule(buf: &mut Buffer, area: Rect, no_color: bool) {
    one(
        buf,
        area,
        Line::styled("─".repeat(usize::from(area.width)), MUTED),
        no_color,
    );
}
fn region(
    buf: &mut Buffer,
    area: Rect,
    lines: &[Line<'_>],
    offset: usize,
    focused: bool,
    reverse: bool,
    no_color: bool,
) {
    if area.is_empty() {
        return;
    }
    rule(buf, area, no_color);
    let content = Rect::new(area.x, area.y + 1, area.width, area.height - 1);
    let offset = offset.min(lines.len().saturating_sub(usize::from(content.height)));
    for (i, line) in lines
        .iter()
        .skip(offset)
        .take(usize::from(content.height))
        .enumerate()
    {
        let row = Rect {
            y: content.y + i as u16,
            height: 1,
            ..content
        };
        if focused {
            one(buf, row, Line::styled("│", ACCENT), no_color);
        }
        let mut line = line.clone();
        if focused && no_color {
            line.style = line.style.patch(if reverse { REVERSED } else { BOLD });
        }
        draw_line(buf, inset(row, 1, 1), &line, no_color);
    }
    scrollbar(buf, content, offset, lines.len(), no_color);
}

fn dropdown_rect(area: Rect, grid: Rect, select: Dropdown<'_>, focus: Focus) -> Rect {
    const MAX_HEIGHT: usize = 12;
    let scroll = controls_scroll(grid.height, focus);
    let anchor = control_rect(grid, select.control, scroll);
    if anchor.is_empty() || select.options.is_empty() {
        return Rect::default();
    }
    let want = if matches!(select.control, ControlId::Indexer | ControlId::Categories) {
        select
            .options
            .iter()
            .map(|text| cell_len(text) + 6)
            .max()
            .unwrap_or(20)
            .max(20)
    } else {
        20
    };
    let width = want.min(usize::from(area.width)) as u16;
    if width < 3 {
        return Rect::default();
    }
    let above = anchor.y - area.y;
    let below = area
        .bottom()
        .saturating_sub(anchor.bottom().saturating_add(1));
    let want = (select.options.len() + 2).min(MAX_HEIGHT);
    let open_down = usize::from(below) >= want || below >= above;
    let height = want.min(usize::from(if open_down { below } else { above })) as u16;
    if height < 3 {
        return Rect::default();
    }
    let x = anchor.x.min(area.right() - width);
    let y = if open_down {
        anchor.bottom()
    } else {
        anchor.y - height
    };
    Rect::new(x, y, width, height)
}

fn dropdown(frame: &mut Frame<'_>, outer: Rect, select: Dropdown<'_>, no_color: bool) {
    if outer.is_empty() {
        return;
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(color_style(MUTED, no_color));
    let body = block.inner(outer);
    frame.render_widget(Clear, outer);
    frame.render_widget(block, outer);
    let buf = frame.buffer_mut();
    let room = usize::from(body.height);
    let selected = select.selected.min(select.options.len() - 1);
    let offset = select
        .offset
        .min(selected)
        .max((selected + 1).saturating_sub(room));
    for (i, option) in select.options.iter().skip(offset).take(room).enumerate() {
        let row = Rect {
            y: body.y + i as u16,
            height: 1,
            ..body
        };
        let focused = offset + i == selected;
        let style = if focused {
            color_style(BOLD.patch(REVERSED).patch(ACCENT), no_color)
        } else {
            Style::default()
        };
        if focused {
            buf.set_style(row, style);
        }
        let content = inset(row, 1, u16::from(select.options.len() > room));
        let line = Line::styled(terminal_text(option), style);
        draw_line(
            buf,
            content,
            &ellipsize_line(&line, usize::from(content.width)),
            no_color,
        );
    }
    scrollbar(buf, body, offset, select.options.len(), no_color);
}

fn draw_query(buf: &mut Buffer, area: Rect, view: &View<'_>) -> Option<Position> {
    let results =
        !view.splash && !view.covered && matches!(view.focus, Focus::Results | Focus::Pane);
    if results && area.width >= 50 {
        let mut line = key_hints([("/", "Search indexers")]);
        let local = key_hints([("Ctrl+F", "Filter these results")]);
        let room = usize::from(area.width).saturating_sub(line_width(&local) + 3);
        if view.query.value.is_empty() {
            line.push_span("…");
        } else {
            line.push_span(": ");
            line.push_span(terminal_text(view.query.value));
        }
        let mut line = ellipsize_line(&line, room);
        line.push_span(Span::styled(" │ ", MUTED));
        line.spans.extend(local.spans);
        draw_line(buf, area, &line, view.no_color);
        return None;
    }

    let focused = view.focus == Focus::Query;
    let prefix = if view.focus == Focus::Control(ControlId::TitleContains) && !view.covered {
        Line::styled("Filtering results live  ·  Query:", BOLD)
    } else if focused && !view.query.value.is_empty() && area.width >= 50 {
        Line::styled("Search indexers:", ACCENT.patch(BOLD))
    } else {
        Line::styled("/", if focused { ACCENT.patch(BOLD) } else { BOLD })
    };
    draw_line(buf, area, &prefix, view.no_color);
    let input = inset(area, line_width(&prefix) as u16 + 2, 0);
    let (query, caret) = input_line(
        input,
        view.query,
        focused,
        if focused { BOLD } else { Style::default() },
    );
    draw_line(buf, input, &query, view.no_color);
    caret
}

pub fn render(frame: &mut Frame<'_>, view: &View<'_>) -> ScreenLayout {
    let area = frame.area();
    let plan = view.measure(area);
    let no_color = view.no_color;
    let buf = frame.buffer_mut();
    draw_line(buf, inset(plan.header, 1, 1), &view.header, no_color);
    for (rect, line) in [
        (plan.chips, &view.chips),
        (plan.show_status, &view.show_status),
    ] {
        let content = inset(rect, 1, 1);
        buf.set_style(content, color_style(MUTED, no_color));
        draw_line(buf, content, line, no_color);
    }
    draw_line(buf, inset(plan.summary, 1, 1), &view.summary, no_color);
    let mut caret = draw_query(buf, inset(plan.query, 1, 1), view);
    if let Some(fields) = view.controls {
        caret = caret.or(controls(
            buf,
            plan.controls,
            fields,
            view.focus,
            view.dropdown.is_some(),
            no_color,
        ));
    }
    match view.body {
        Body::Pane(lines) => {
            let focused = view.focus == Focus::Pane;
            if focused {
                for y in plan.body.y..plan.body.bottom() {
                    let row = Rect {
                        y,
                        height: 1,
                        ..plan.body
                    };
                    one(buf, row, Line::styled("│", ACCENT), no_color);
                }
            }
            let mut available = inset(plan.body, 1, 0);
            take_top(&mut available, 1);
            if view.splash {
                // The app has already wrapped the pane to its inner width.
                let spare = usize::from(available.height).saturating_sub(lines.len());
                for line in splash_logo(usize::from(available.width), spare) {
                    draw_line(buf, take_top(&mut available, 1), &line, no_color);
                }
            }
            for line in lines {
                if available.is_empty() {
                    break;
                }
                let width = usize::from(available.width);
                if line_width(line) <= width {
                    draw_line(buf, take_top(&mut available, 1), line, no_color);
                } else {
                    for line in wrap_text(line, width)
                        .iter()
                        .take(usize::from(available.height))
                    {
                        draw_line(buf, take_top(&mut available, 1), line, no_color);
                    }
                }
            }
        }
        Body::Table {
            table,
            cursor,
            offset,
        } => table.draw(
            buf,
            plan.body,
            cursor,
            offset,
            view.focus == Focus::Results,
            no_color,
        ),
    }
    region(
        buf,
        plan.details,
        view.details,
        view.details_offset,
        view.focus == Focus::Details,
        true,
        no_color,
    );
    region(
        buf,
        plan.status,
        view.status,
        view.status_offset,
        view.focus == Focus::Status,
        false,
        no_color,
    );
    let mut selection = plan.selection;
    if selection.height == 2 {
        rule(buf, take_top(&mut selection, 1), no_color);
    }
    draw_line(buf, inset(selection, 1, 1), &view.selection, no_color);
    // If height forced the chip row out, keep its shortcuts in the footer.
    let hints: Vec<_> = view
        .hints
        .iter()
        .copied()
        .filter(|h| plan.chips.is_empty() || !h.action.on_filter_line())
        .collect();
    let footer = fit(&hints, usize::from(plan.footer.width));
    draw_line(buf, inset(plan.footer, 1, 1), &footer, no_color);
    if let Some(select) = view.dropdown {
        dropdown(frame, plan.dropdown, select, no_color);
    } else if !view.covered
        && let Some(caret) = caret
    {
        frame.set_cursor_position(caret);
    }
    plan
}
