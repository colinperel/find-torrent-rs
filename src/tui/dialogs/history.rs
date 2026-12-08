//! Ctrl+R: filter a snapshot of query history and run the chosen query.

use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::Line,
};

use super::chrome::{centered, default_width, draw_lines, draw_scrollbar, frame_box, percent};
use crate::formatting::terminal_text;
use crate::python::python_strip;
use crate::titles::casefold;
use crate::tui::controls::Edit;
use crate::tui::layout::input_line;
use crate::tui::presentation::{ACCENT, BOLD, MUTED, wrap_text};

const PLACEHOLDER: &str = "filter history…";
const EMPTY: &str = "no matching queries";
const HIGHLIGHT: Style = Style::new()
    .fg(Color::Magenta)
    .add_modifier(Modifier::BOLD.union(Modifier::REVERSED));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Filter,
    List,
}

/// What a key did to the history picker.
pub(super) enum HistoryReply {
    Stay,
    Close,
    Run(String),
}

/// The history picker: newest first, filtered by a casefolded substring.
pub struct HistorySearch {
    /// Newest first.
    entries: Vec<String>,
    filter: Edit,
    /// Indices into `entries` that match the filter.
    matches: Vec<usize>,
    highlighted: Option<usize>,
    focus: Focus,
    offset: usize,
}

struct Layout {
    rect: Rect,
    title: Vec<Line<'static>>,
    content: Rect,
    list_rows: usize,
    /// Each option's wrapped rows.
    options: Vec<Vec<Line<'static>>>,
}

impl HistorySearch {
    pub(crate) fn new(entries: &[String], initial_query: &str) -> Self {
        let mut search = Self {
            entries: entries.iter().rev().cloned().collect(),
            filter: Edit::new(initial_query),
            matches: Vec::new(),
            highlighted: None,
            focus: Focus::Filter,
            offset: 0,
        };
        search.refilter();
        search
    }

    fn refilter(&mut self) {
        let needle = casefold(python_strip(self.filter.value()));
        self.matches = (0..self.entries.len())
            .filter(|&i| casefold(&self.entries[i]).contains(&needle))
            .collect();
        self.highlighted = (!self.matches.is_empty()).then_some(0);
        self.offset = 0;
    }

    /// The options as shown, newest first.
    pub fn options(&self) -> Vec<String> {
        self.matches
            .iter()
            .map(|&i| terminal_text(&self.entries[i]))
            .collect()
    }

    /// The highlighted option's position among the shown options.
    pub fn highlighted(&self) -> Option<usize> {
        self.highlighted
    }

    pub fn filter(&self) -> &str {
        self.filter.value()
    }

    fn move_by(&mut self, delta: isize) {
        let last = self.matches.len().checked_sub(1);
        self.highlighted = match (self.highlighted, last) {
            (_, None) => None,
            (None, Some(last)) => Some(if delta < 0 { last } else { 0 }),
            (Some(at), Some(last)) => Some(at.saturating_add_signed(delta).min(last)),
        };
    }

    fn select(&self) -> HistoryReply {
        match self.highlighted.and_then(|at| self.matches.get(at)) {
            Some(&i) => HistoryReply::Run(self.entries[i].clone()),
            None => HistoryReply::Stay,
        }
    }

    pub(super) fn paste(&mut self, text: &str) {
        if self.focus == Focus::Filter && self.filter.paste(text) {
            self.refilter();
        }
    }

    pub(super) fn key(
        &mut self,
        code: KeyCode,
        mods: KeyModifiers,
        clipboard: &mut String,
        screen: Rect,
    ) -> HistoryReply {
        let ctrl = mods == KeyModifiers::CONTROL;
        match code {
            KeyCode::Esc => return HistoryReply::Close,
            KeyCode::Up if mods.is_empty() => self.move_by(-1),
            KeyCode::Down if mods.is_empty() => self.move_by(1),
            KeyCode::Char('p') if ctrl => self.move_by(-1),
            KeyCode::Char('n') if ctrl => self.move_by(1),
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Filter => Focus::List,
                    Focus::List => Focus::Filter,
                }
            }
            KeyCode::Enter => return self.select(),
            code if self.focus == Focus::List => {
                let page = self.layout(screen).list_rows.max(1) as isize;
                match code {
                    KeyCode::Home => self.highlighted = (!self.matches.is_empty()).then_some(0),
                    KeyCode::End => self.highlighted = self.matches.len().checked_sub(1),
                    KeyCode::PageUp => self.move_by(-page),
                    KeyCode::PageDown => self.move_by(page),
                    _ => {}
                }
            }
            code => {
                if self.filter.key(code, mods, clipboard) {
                    self.refilter();
                }
            }
        }
        HistoryReply::Stay
    }

    fn layout(&self, screen: Rect) -> Layout {
        let width = default_width(screen.width);
        let content = width.saturating_sub(4);
        let title = wrap_text(
            &Line::styled("Search history (enter runs · esc closes)", BOLD),
            content,
        );
        let cap = percent(screen.height, 50).max(1);
        let wrap = |w: usize| -> Vec<Vec<Line<'static>>> {
            if self.matches.is_empty() {
                return vec![vec![Line::styled(EMPTY, MUTED)]];
            }
            self.options()
                .into_iter()
                .map(|text| wrap_text(&Line::raw(text), w.max(1)))
                .collect()
        };
        let mut options = wrap(content);
        if options.iter().map(Vec::len).sum::<usize>() > cap {
            options = wrap(content.saturating_sub(1));
        }
        let total: usize = options.iter().map(Vec::len).sum();
        let max_height = percent(screen.height, 90).max(4);
        let list_rows = total
            .min(cap)
            .min(max_height.saturating_sub(3 + title.len()));
        let rect = centered(screen, width, 2 + title.len() + 1 + list_rows);
        let content = Rect {
            x: rect.x + 2,
            y: rect.y + 1,
            width: rect.width.saturating_sub(4),
            height: rect.height.saturating_sub(2),
        };
        Layout {
            rect,
            title,
            content,
            list_rows,
            options,
        }
    }

    pub(super) fn draw(&mut self, buf: &mut Buffer, screen: Rect) -> Option<Position> {
        let layout = self.layout(screen);
        frame_box(buf, layout.rect);
        let area = layout.content;
        let title_rows = layout.title.len() as u16;
        draw_lines(
            buf,
            Rect {
                height: title_rows,
                ..area
            }
            .intersection(area),
            &layout.title,
            0,
        );
        // The filter: a left rule, one cell of padding, then the text.
        let y = area.y + title_rows;
        let focused = self.focus == Focus::Filter;
        let rule = if focused { ACCENT } else { MUTED };
        if y < area.bottom() {
            buf.set_string(area.x, y, "│", rule);
        }
        let field = Rect {
            x: area.x + 2,
            y,
            width: area.width.saturating_sub(3),
            height: 1,
        }
        .intersection(area);
        let (line, cursor) = input_line(
            field,
            self.filter.view(PLACEHOLDER, false),
            focused,
            Style::default(),
        );
        buf.set_line(field.x, field.y, &line, field.width);
        // The options, highlighted one reversed.
        let rows: Vec<(usize, Line<'static>)> = layout
            .options
            .iter()
            .enumerate()
            .flat_map(|(i, lines)| lines.iter().cloned().map(move |line| (i, line)))
            .collect();
        let list = Rect {
            y: y + 1,
            height: layout.list_rows as u16,
            ..area
        }
        .intersection(area);
        if let Some(at) = self.highlighted {
            let first = rows.iter().position(|(i, _)| *i == at).unwrap_or(0);
            let last = rows.iter().rposition(|(i, _)| *i == at).unwrap_or(first);
            if first < self.offset {
                self.offset = first;
            } else if last >= self.offset + layout.list_rows {
                self.offset = last + 1 - layout.list_rows.max(1);
            }
        }
        self.offset = self.offset.min(rows.len().saturating_sub(layout.list_rows));
        let scrolls = rows.len() > layout.list_rows;
        let text_width = list.width.saturating_sub(u16::from(scrolls));
        for (row, (i, line)) in rows
            .iter()
            .skip(self.offset)
            .take(layout.list_rows)
            .enumerate()
        {
            let y = list.y + row as u16;
            if Some(*i) == self.highlighted {
                buf.set_style(
                    Rect {
                        x: list.x,
                        y,
                        width: text_width,
                        height: 1,
                    },
                    HIGHLIGHT,
                );
                let mut line = line.clone();
                for span in &mut line.spans {
                    span.style = span.style.patch(HIGHLIGHT);
                }
                buf.set_line(list.x, y, &line, text_width);
            } else {
                buf.set_line(list.x, y, &Line::from(line.spans.clone()), text_width);
            }
        }
        draw_scrollbar(
            buf,
            list.right().saturating_sub(1),
            list.y,
            layout.list_rows,
            rows.len(),
            self.offset,
        );
        cursor
    }
}
