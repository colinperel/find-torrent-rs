//! Textual's `OptionList` behaviour, shared by the history picker and Up
//! Next: arrows wrap around the ends, pages move by rendered rows, and the
//! view scrolls to the highlight only when the highlight moves.

use crossterm::event::KeyCode;
use ratatui::{buffer::Buffer, layout::Rect, style::Style, text::Line};

use super::chrome::draw_scrollbar;
/// The highlight and scroll position of a list of wrapped options.
#[derive(Debug, Clone)]
pub(crate) struct OptionList {
    highlighted: Option<usize>,
    /// The first rendered row in view.
    offset: usize,
    /// The highlight moved: bring it into view at the next draw.
    follow: bool,
}

impl OptionList {
    pub(crate) fn new(highlighted: Option<usize>) -> Self {
        Self {
            highlighted,
            offset: 0,
            follow: true,
        }
    }

    pub(crate) fn highlighted(&self) -> Option<usize> {
        self.highlighted
    }

    /// The first rendered row in view.
    #[cfg(test)]
    pub(crate) fn offset(&self) -> usize {
        self.offset
    }

    /// New options: scroll to the top and highlight `highlighted`.
    pub(crate) fn reset(&mut self, highlighted: Option<usize>) {
        *self = Self::new(highlighted);
    }

    pub(crate) fn highlight(&mut self, highlighted: Option<usize>) {
        self.highlighted = highlighted;
        self.follow = true;
    }

    /// Up / Down: the previous or next option, wrapping at the ends.
    pub(crate) fn step(&mut self, forward: bool, count: usize) {
        let Some(last) = count.checked_sub(1) else {
            return self.highlight(None);
        };
        self.highlight(Some(match (self.highlighted, forward) {
            (None, true) => 0,
            (None, false) => last,
            (Some(at), true) if at >= last => 0,
            (Some(at), true) => at + 1,
            (Some(0), false) => last,
            (Some(at), false) => (at - 1).min(last),
        }));
    }

    /// A navigation key on the focused list; `false` when it is not one.
    /// `heights` are the options' rendered rows, `count` how many of them
    /// can be highlighted (none when the only option is a disabled note),
    /// and `view` the rows the list shows.
    pub(crate) fn key(
        &mut self,
        code: KeyCode,
        count: usize,
        heights: &[usize],
        view: usize,
    ) -> bool {
        let last = count.checked_sub(1);
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.step(false, count),
            KeyCode::Down | KeyCode::Char('j') => self.step(true, count),
            KeyCode::Home | KeyCode::Char('g') => self.highlight(last.map(|_| 0)),
            KeyCode::End | KeyCode::Char('G') => self.highlight(last),
            KeyCode::PageUp => self.page(false, count, heights, view),
            KeyCode::PageDown => self.page(true, count, heights, view),
            _ => return false,
        }
        true
    }

    /// One page of rendered rows from the highlight's first row, onto the
    /// option that covers that row; never wraps.
    fn page(&mut self, forward: bool, count: usize, heights: &[usize], view: usize) {
        let Some(last) = count.checked_sub(1) else {
            return self.highlight(None);
        };
        let Some(at) = self.highlighted else {
            return self.highlight(Some(if forward { last } else { 0 }));
        };
        let total: usize = heights.iter().sum();
        let start: usize = heights.iter().take(at).sum();
        let row = if forward {
            (start + view).min(total.saturating_sub(1))
        } else {
            start.saturating_sub(view)
        };
        let mut covered = 0;
        let target = heights
            .iter()
            .position(|height| {
                covered += height;
                covered > row
            })
            .unwrap_or(last);
        self.highlight(Some(target.min(last)));
    }

    /// Scroll so the highlight's first `view` rows show, by the least
    /// movement; an option taller than the view shows from its top.
    fn scroll_to_highlight(&mut self, heights: &[usize], view: usize) {
        let Some(at) = self.highlighted.filter(|&at| at < heights.len()) else {
            return;
        };
        let start: usize = heights.iter().take(at).sum();
        let height = heights[at].min(view);
        if start >= self.offset && start + height <= self.offset + view {
            return;
        }
        let to_top = start;
        let to_bottom = (start + height).saturating_sub(view);
        self.offset = if to_top.abs_diff(self.offset) <= to_bottom.abs_diff(self.offset) {
            to_top
        } else {
            to_bottom
        };
    }

    /// Draw `options` (each its wrapped rows) into `area`, the highlighted
    /// one in `highlight`, with a scrollbar in the last column when they
    /// overflow. The text was wrapped one cell narrower in that case.
    pub(crate) fn draw(
        &mut self,
        buf: &mut Buffer,
        area: Rect,
        options: &[Vec<Line<'static>>],
        highlight: Style,
    ) {
        let area = area.intersection(*buf.area());
        let view = usize::from(area.height);
        let heights: Vec<usize> = options.iter().map(Vec::len).collect();
        let total: usize = heights.iter().sum();
        if std::mem::take(&mut self.follow) {
            self.scroll_to_highlight(&heights, view);
        }
        self.offset = self.offset.min(total.saturating_sub(view));
        if area.is_empty() {
            return;
        }
        let scrolls = total > view;
        let text_width = area.width.saturating_sub(u16::from(scrolls));
        let rows = options
            .iter()
            .enumerate()
            .flat_map(|(i, lines)| lines.iter().map(move |line| (i, line)))
            .skip(self.offset)
            .take(view);
        for (y, (i, line)) in (area.y..).zip(rows) {
            if Some(i) == self.highlighted {
                buf.set_style(Rect::new(area.x, y, text_width, 1), highlight);
                let mut line = line.clone();
                for span in &mut line.spans {
                    span.style = span.style.patch(highlight);
                }
                buf.set_line(area.x, y, &line, text_width);
            } else {
                buf.set_line(area.x, y, line, text_width);
            }
        }
        draw_scrollbar(
            buf,
            area.right().saturating_sub(1),
            area.y,
            view,
            total,
            self.offset,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Textual's OptionList: cursor_up/down wrap (find_next_enabled).
    #[test]
    fn arrows_wrap_around_the_ends() {
        let mut list = OptionList::new(Some(0));
        list.step(false, 3);
        assert_eq!(list.highlighted(), Some(2));
        list.step(true, 3);
        assert_eq!(list.highlighted(), Some(0));
        let mut empty = OptionList::new(None);
        empty.step(true, 0);
        assert_eq!(empty.highlighted(), None);
    }

    // OptionList._move_page: the option covering the row one view-height
    // from the highlight's first row, clamped, never wrapping.
    #[test]
    fn pages_move_by_rendered_rows() {
        let heights = [1, 3, 1, 1, 2, 1];
        let mut list = OptionList::new(Some(0));
        for (expected, why) in [
            (1, "row 0 + 3 is in option 1"),
            (2, "row 1 + 3"),
            (4, "row 4 + 3"),
            (5, "clamped to the last row"),
            (5, "no wrap"),
        ] {
            list.key(KeyCode::PageDown, 6, &heights, 3);
            assert_eq!(list.highlighted(), Some(expected), "{why}");
        }
        for (expected, why) in [(3, "row 8 - 3"), (1, "row 5 - 3"), (0, "clamped to row 0")] {
            list.key(KeyCode::PageUp, 6, &heights, 3);
            assert_eq!(list.highlighted(), Some(expected), "{why}");
        }
    }

    #[test]
    fn an_oversized_option_draws_from_its_top_every_frame() {
        let options: Vec<Vec<Line<'static>>> = vec![
            vec![Line::raw("a")],
            (0..6).map(|i| Line::raw(format!("tall {i}"))).collect(),
            vec![Line::raw("c")],
        ];
        let mut list = OptionList::new(Some(1));
        let mut frames = Vec::new();
        for _ in 0..4 {
            let mut buf = Buffer::empty(Rect::new(0, 0, 12, 3));
            list.draw(&mut buf, Rect::new(0, 0, 12, 3), &options, Style::default());
            frames.push(buf);
        }
        assert!(
            frames.windows(2).all(|pair| pair[0] == pair[1]),
            "stable frames"
        );
        assert_eq!(list.offset, 1, "the tall option's first row on top");
    }

    #[test]
    fn vim_keys_navigate_and_jump_in_option_list() {
        let heights = [1, 1, 1, 1];
        let mut list = OptionList::new(Some(0));
        assert!(list.key(KeyCode::Char('j'), 4, &heights, 4));
        assert_eq!(list.highlighted(), Some(1));
        assert!(list.key(KeyCode::Char('G'), 4, &heights, 4));
        assert_eq!(list.highlighted(), Some(3));
        assert!(list.key(KeyCode::Char('k'), 4, &heights, 4));
        assert_eq!(list.highlighted(), Some(2));
        assert!(list.key(KeyCode::Char('g'), 4, &heights, 4));
        assert_eq!(list.highlighted(), Some(0));
        // Wrapping matches Up/Down.
        assert!(list.key(KeyCode::Char('k'), 4, &heights, 4));
        assert_eq!(list.highlighted(), Some(3));
        assert!(list.key(KeyCode::Char('j'), 4, &heights, 4));
        assert_eq!(list.highlighted(), Some(0));
    }
}
