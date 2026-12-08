//! Dialog geometry and drawing shared by every modal.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    symbols::border,
    text::Line,
    widgets::{Block, Borders, Clear, Widget},
};

use crate::formatting::cell_len;
use crate::terminal::divide_line;
use crate::tui::presentation::MUTED;

/// `n%` of `total` cells, rounded down like the oracle's percentage sizes.
pub(crate) fn percent(total: u16, n: u16) -> usize {
    usize::from(total) * usize::from(n) / 100
}

/// The default dialog width: 80% of the screen, at most 96 cells.
pub(crate) fn default_width(screen: u16) -> usize {
    percent(screen, 80).min(96)
}

/// `width × height` centred on `screen`, clipped to it.
pub(crate) fn centered(screen: Rect, width: usize, height: usize) -> Rect {
    let width = u16::try_from(width).unwrap_or(u16::MAX).min(screen.width);
    let height = u16::try_from(height).unwrap_or(u16::MAX).min(screen.height);
    Rect {
        x: screen.x + (screen.width - width) / 2,
        y: screen.y + (screen.height - height) / 2,
        width,
        height,
    }
}

/// Clear `rect` and draw the rounded muted border; returns the inside.
pub(crate) fn frame_box(buf: &mut Buffer, rect: Rect) -> Rect {
    Clear.render(rect, buf);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_set(border::ROUNDED)
        .border_style(MUTED);
    let inner = block.inner(rect);
    block.render(rect, buf);
    inner
}

/// Draw `lines[offset..]` into `area`, one per row, clipped to its width.
pub(crate) fn draw_lines(buf: &mut Buffer, area: Rect, lines: &[Line<'_>], offset: usize) {
    for (row, line) in lines
        .iter()
        .skip(offset)
        .take(usize::from(area.height))
        .enumerate()
    {
        let y = area.y + row as u16;
        buf.set_line(area.x, y, line, area.width);
    }
}

/// A one-cell vertical scrollbar at column `x`, rows `y..y+rows`.
pub(crate) fn draw_scrollbar(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    rows: usize,
    total: usize,
    offset: usize,
) {
    if rows == 0 || total <= rows {
        return;
    }
    let thumb = (rows * rows).div_ceil(total).clamp(1, rows);
    let max_offset = total - rows;
    let start = ((rows - thumb) * offset.min(max_offset)).div_ceil(max_offset.max(1));
    for row in 0..rows {
        let symbol = if (start..start + thumb).contains(&row) {
            "█"
        } else {
            "▕"
        };
        buf.set_string(x, y + row as u16, symbol, MUTED);
    }
}

/// Vertical scroll of a focused scroll area: the oracle's scroll bindings.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Scroll {
    pub offset: usize,
}

impl Scroll {
    /// Apply a scroll key; `false` when the key is not a scroll key.
    pub(crate) fn key(&mut self, code: KeyCode, rows: usize, total: usize) -> bool {
        let max = total.saturating_sub(rows);
        self.offset = match code {
            KeyCode::Up => self.offset.saturating_sub(1),
            KeyCode::Down => self.offset + 1,
            KeyCode::PageUp => self.offset.saturating_sub(rows.max(1)),
            KeyCode::PageDown => self.offset + rows.max(1),
            KeyCode::Home => 0,
            KeyCode::End => max,
            _ => return false,
        }
        .min(max);
        true
    }

    pub(crate) fn clamp(&mut self, rows: usize, total: usize) -> usize {
        self.offset = self.offset.min(total.saturating_sub(rows));
        self.offset
    }
}

/// A text dialog laid out for one screen size: rows of title, a scrolling
/// body and fixed footer rows, inside a bordered box.
pub(crate) struct Sheet {
    rect: Rect,
    /// Content columns inside the border: left padding, right padding.
    pad: (u16, u16),
    title: Vec<Line<'static>>,
    body: Vec<Line<'static>>,
    body_rows: usize,
    /// The scrollbar column, when the body scrolls or reserves a gutter.
    bar: Option<u16>,
    footer: Vec<Line<'static>>,
}

/// What a [`Sheet`] is built from.
pub(crate) struct SheetSpec {
    pub width: usize,
    pub pad: (usize, usize),
    /// Reserve the scrollbar column even when nothing scrolls.
    pub gutter: bool,
    pub title: Vec<Line<'static>>,
    /// The most rows the body may take before it scrolls (besides 90% of
    /// the screen for the whole dialog).
    pub body_cap: usize,
    pub footer: Vec<Line<'static>>,
}

impl SheetSpec {
    /// The body's text width with no scrollbar.
    pub(crate) fn content_width(&self) -> usize {
        self.width
            .saturating_sub(2 + self.pad.0 + self.pad.1 + usize::from(self.gutter))
    }

    /// Lay out `body(width)` on `screen`; a body that has to scroll without
    /// a reserved gutter is laid out again one cell narrower.
    pub(crate) fn layout(self, screen: Rect, body: impl Fn(usize) -> Vec<Line<'static>>) -> Sheet {
        let max_height = percent(screen.height, 90).max(3);
        let fixed = 2 + self.title.len() + self.footer.len();
        let cap = self.body_cap.min(max_height.saturating_sub(fixed));
        let width = self.content_width();
        let mut lines = body(width);
        let scrolls = lines.len() > cap;
        if scrolls && !self.gutter {
            lines = body(width.saturating_sub(1));
        }
        let body_rows = lines.len().min(cap);
        let rect = centered(screen, self.width, fixed + body_rows);
        let right = rect.x + rect.width.saturating_sub(1 + self.pad.1 as u16);
        let bar = (self.gutter || lines.len() > body_rows).then(|| right.saturating_sub(1));
        Sheet {
            rect,
            pad: (self.pad.0 as u16, self.pad.1 as u16),
            title: self.title,
            body: lines,
            body_rows,
            bar,
            footer: self.footer,
        }
    }
}

impl Sheet {
    pub(crate) fn body_rows(&self) -> usize {
        self.body_rows
    }

    pub(crate) fn body_len(&self) -> usize {
        self.body.len()
    }

    /// A body that is cut rather than scrolled.
    pub(crate) fn no_scrollbar(&mut self) {
        self.bar = None;
        self.body.truncate(self.body_rows);
    }

    /// Draw the sheet; `scroll` is clamped to what the body can show.
    pub(crate) fn draw(&self, buf: &mut Buffer, scroll: &mut Scroll) {
        let inner = frame_box(buf, self.rect);
        let left = inner.x + self.pad.0;
        let width = inner.width.saturating_sub(self.pad.0 + self.pad.1);
        let mut y = inner.y;
        let mut band = |lines: &[Line<'_>], rows: usize, width: u16, offset: usize, y: &mut u16| {
            let area = Rect {
                x: left,
                y: *y,
                width,
                height: rows as u16,
            }
            .intersection(inner);
            draw_lines(buf, area, lines, offset);
            *y += rows as u16;
        };
        band(&self.title, self.title.len(), width, 0, &mut y);
        let offset = scroll.clamp(self.body_rows, self.body.len());
        let body_y = y;
        let text = width.saturating_sub(u16::from(self.bar.is_some()));
        band(&self.body, self.body_rows, text, offset, &mut y);
        band(&self.footer, self.footer.len(), width, 0, &mut y);
        if let Some(x) = self.bar {
            draw_scrollbar(buf, x, body_y, self.body_rows, self.body.len(), offset);
        }
    }
}

/// Text wrapped as a Textual widget (a `Static`, an `OptionList` prompt)
/// wraps it, `Content.wrap`: Rich's `divide_line` at whitespace, folding a
/// word wider than the line by cells, and every line but a paragraph's last
/// loses its trailing whitespace. Unlike [`wrap_text`] (release text and the
/// oracle's own dialog wrapping), a long word never breaks at `.`.
///
/// [`wrap_text`]: crate::tui::presentation::wrap_text
pub(crate) fn wrap_content(line: &Line<'_>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let text: Vec<char> = line
        .spans
        .iter()
        .flat_map(|span| span.content.chars())
        .collect();
    let mut lines = Vec::new();
    let mut origin = 0;
    for paragraph in text.split(|&c| c == '\n') {
        let limit = isize::try_from(width).unwrap_or(isize::MAX);
        let breaks = divide_line(paragraph, limit, true);
        let bounds: Vec<usize> = std::iter::once(0)
            .chain(breaks)
            .chain(std::iter::once(paragraph.len()))
            .collect();
        let last = bounds.len() - 2;
        for (index, pair) in bounds.windows(2).enumerate() {
            let (start, mut end) = (pair[0], pair[1]);
            if index < last {
                while end > start && paragraph[end - 1].is_whitespace() {
                    end -= 1;
                }
            }
            // Crop to the width (a trailing run of spaces on the last line).
            let mut cells = 0;
            let mut cropped = start;
            for &c in &paragraph[start..end] {
                cells += cell_len(c.encode_utf8(&mut [0; 4]));
                if cells > width {
                    break;
                }
                cropped += 1;
            }
            lines.push(char_slice(line, origin + start..origin + cropped));
        }
        origin += paragraph.len() + 1;
    }
    lines
}

/// The characters `range` of `line`, keeping each span's style.
fn char_slice(line: &Line<'_>, range: std::ops::Range<usize>) -> Line<'static> {
    let mut at = 0;
    let mut spans = Vec::new();
    for span in &line.spans {
        let len = span.content.chars().count();
        let (from, to) = (range.start.max(at), range.end.min(at + len));
        if from < to {
            let text: String = span
                .content
                .chars()
                .skip(from - at)
                .take(to - from)
                .collect();
            spans.push(ratatui::text::Span::styled(text, span.style));
        }
        at += len;
    }
    Line::from(spans).style(line.style)
}
