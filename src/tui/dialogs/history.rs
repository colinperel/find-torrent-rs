//! Ctrl+R: filter a snapshot of query history and run the chosen query.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use super::chrome::{centered, default_width, draw_lines, frame_box, percent, wrap_content};
use super::options::OptionList;
use crate::formatting::terminal_text;
use crate::python::python_strip;
use crate::titles::casefold;
use crate::tui::controls::{Edit, logical_key};
use crate::tui::footer::BACK_KEYS;
use crate::tui::layout::input_line;
use crate::tui::presentation::{ACCENT, BOLD, MUTED, key_hints};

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
    list: OptionList,
    focus: Focus,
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
            list: OptionList::new(None),
            focus: Focus::Filter,
        };
        // Textual's Input selects its whole value when it takes focus.
        search.filter.select_all();
        search.refilter();
        search
    }

    fn refilter(&mut self) {
        let needle = casefold(python_strip(self.filter.value()));
        self.matches = (0..self.entries.len())
            .filter(|&i| casefold(&self.entries[i]).contains(&needle))
            .collect();
        self.list.reset((!self.matches.is_empty()).then_some(0));
    }

    /// The options as shown, newest first.
    pub fn options(&self) -> Vec<String> {
        self.matches
            .iter()
            .map(|&i| terminal_text(&self.entries[i]))
            .collect()
    }

    /// The highlighted option's position among the shown options.
    #[cfg(test)]
    pub fn highlighted(&self) -> Option<usize> {
        self.list.highlighted()
    }

    #[cfg(test)]
    pub(super) fn list(&self) -> &OptionList {
        &self.list
    }

    #[cfg(test)]
    pub fn filter(&self) -> &str {
        self.filter.value()
    }

    /// The filter has focus (else the list does).
    #[cfg(test)]
    pub fn filter_focused(&self) -> bool {
        self.focus == Focus::Filter
    }

    fn select(&self) -> HistoryReply {
        match self.list.highlighted().and_then(|at| self.matches.get(at)) {
            Some(&i) => HistoryReply::Run(self.entries[i].clone()),
            None => HistoryReply::Stay,
        }
    }

    pub(super) fn paste(&mut self, text: &str) {
        if self.focus == Focus::Filter && self.filter.paste(text) {
            self.refilter();
        }
    }

    /// The screen's bindings (Esc, Up/Down, Ctrl+P/Ctrl+N), focus moves,
    /// then the focused widget: the filter's line editor or the list.
    pub(super) fn key(
        &mut self,
        key: KeyEvent,
        clipboard: &mut String,
        screen: Rect,
    ) -> HistoryReply {
        let count = self.matches.len();
        let Some((code, mods)) = logical_key(&key) else {
            return HistoryReply::Stay;
        };
        let plain = mods.is_empty().then_some(code);
        match plain {
            Some(KeyCode::Esc) => return HistoryReply::Close,
            Some(KeyCode::Enter) => return self.select(),
            Some(KeyCode::Up) => self.list.step(false, count),
            Some(KeyCode::Down) => self.list.step(true, count),
            Some(KeyCode::Tab | KeyCode::BackTab) => {
                self.focus = match self.focus {
                    Focus::Filter => Focus::List,
                    Focus::List => {
                        self.filter.select_all();
                        Focus::Filter
                    }
                }
            }
            _ if super::ctrl(&key, 'p') => self.list.step(false, count),
            _ if super::ctrl(&key, 'n') => self.list.step(true, count),
            Some(code) if self.focus == Focus::List => {
                let layout = self.layout(screen);
                let heights: Vec<usize> = layout.options.iter().map(Vec::len).collect();
                self.list.key(code, count, &heights, layout.list_rows);
            }
            _ if self.focus == Focus::Filter && self.filter.key(code, mods, clipboard) => {
                self.refilter();
            }
            _ => {}
        }
        HistoryReply::Stay
    }

    fn layout(&self, screen: Rect) -> Layout {
        let width = default_width(screen.width);
        let content = width.saturating_sub(4);
        let mut title = Line::from(Span::styled("Search history", BOLD));
        title.push_span("   ");
        let mut hints = Vec::new();
        if self.matches.len() > 1 {
            hints.push(("↑↓", "move"));
        }
        if !self.matches.is_empty() {
            hints.push(("Enter", "runs"));
        }
        hints.push((BACK_KEYS, "closes"));
        title.spans.extend(key_hints(hints).spans);
        let title = wrap_content(&title, content);
        let cap = percent(screen.height, 50).max(1);
        let wrap = |w: usize| -> Vec<Vec<Line<'static>>> {
            if self.matches.is_empty() {
                return vec![vec![Line::styled(EMPTY, MUTED)]];
            }
            self.options()
                .into_iter()
                .map(|text| wrap_content(&Line::raw(text), w.max(1)))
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

    /// Draw the picker; the cursor position while the filter has focus and
    /// shows.
    pub(super) fn draw(&mut self, buf: &mut Buffer, screen: Rect) -> Option<Position> {
        let layout = self.layout(screen);
        frame_box(buf, layout.rect);
        let area = layout.content;
        let title_rows = u16::try_from(layout.title.len()).unwrap_or(u16::MAX);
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
        let y = area.y.saturating_add(title_rows);
        let focused = self.focus == Focus::Filter;
        let rule = Rect {
            y,
            height: 1,
            width: 1,
            ..area
        }
        .intersection(area);
        if !rule.is_empty() {
            buf.set_string(rule.x, rule.y, "│", if focused { ACCENT } else { MUTED });
        }
        let field = Rect {
            x: area.x + 2,
            y,
            width: area.width.saturating_sub(3),
            height: 1,
        }
        .intersection(area);
        let mut cursor = None;
        if !field.is_empty() {
            let (line, at) = input_line(
                field,
                self.filter.view(PLACEHOLDER, false),
                focused,
                Style::default(),
            );
            buf.set_line(field.x, field.y, &line, field.width);
            cursor = at;
        }
        // The options, the highlighted one reversed.
        let list = Rect {
            y: y.saturating_add(1),
            height: u16::try_from(layout.list_rows).unwrap_or(u16::MAX),
            ..area
        }
        .intersection(area);
        self.list.draw(buf, list, &layout.options, HIGHLIGHT);
        cursor
    }
}
