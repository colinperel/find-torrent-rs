//! Cursor moves reveal the new row at the next frame. The wheel and a full
//! page scroll the view itself, but only the wheel pins an overtaken cursor
//! to the nearest visible edge. Rebuilt rows start from the top and reveal
//! the cursor, and a table that shrinks reveals it too.

use std::ops::Range;

/// The first row on screen, and how the next frame moves it.
#[derive(Clone, Debug, Default)]
pub(super) struct RowScroll {
    top: usize,
    /// Body rows in the last frame.
    rows: usize,
    /// The cursor's row is to be shown at the next frame.
    reveal: bool,
}

impl RowScroll {
    /// The first row on screen.
    pub(super) fn top(&self) -> usize {
        self.top
    }

    /// The cursor moved: show its row at the next frame.
    pub(super) fn follow(&mut self) {
        self.reveal = true;
    }

    /// Rows rebuilt from scratch: back to the top, then show the cursor.
    pub(super) fn reset(&mut self) {
        self.top = 0;
        self.reveal = true;
    }

    /// Scroll the least that shows `cursor`'s row now, as a move does first
    /// with the row it leaves.
    pub(super) fn show(&mut self, cursor: usize) {
        self.settle(cursor);
        self.show_row(cursor);
    }

    /// Scroll `delta` rows within `len`, the cursor staying where it is.
    pub(super) fn scroll(&mut self, delta: isize, len: usize, cursor: usize) {
        self.settle(cursor);
        let last = len.saturating_sub(self.rows.max(1));
        self.top = self.top.saturating_add_signed(delta).min(last);
    }

    /// Scroll the viewport and return the nearest visible cursor position.
    pub(super) fn wheel(&mut self, delta: isize, len: usize, cursor: usize) -> usize {
        self.scroll(delta, len, cursor);
        cursor.clamp(self.top, self.top + self.rows.saturating_sub(1))
    }

    /// Settle the viewport and report the rows actually drawn this frame.
    pub(super) fn frame(&mut self, visible: usize, len: usize, cursor: usize) -> Range<usize> {
        if visible < self.rows {
            self.reveal = true;
        }
        self.rows = visible.max(1);
        self.settle(cursor);
        self.top = self.top.min(len.saturating_sub(self.rows));
        self.top..(self.top + visible).min(len)
    }

    /// A reveal still pending happens before anything else moves the view.
    fn settle(&mut self, cursor: usize) {
        if std::mem::take(&mut self.reveal) {
            self.show_row(cursor);
        }
    }

    fn show_row(&mut self, row: usize) {
        self.top = self
            .top
            .min(row)
            .max((row + 1).saturating_sub(self.rows.max(1)));
    }
}
