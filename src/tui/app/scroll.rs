//! Where the results table is scrolled, kept as the reference's table keeps
//! it: the view moves only when told to. A cursor that moves is shown at the
//! next frame, laid out for that frame; a cursor that cannot move leaves the
//! view alone. The wheel and a full page scroll the view itself. Rows rebuilt
//! from scratch start again from the top, then show the cursor, and a table
//! that shrinks shows it too.

/// The first row on screen, and how the next frame moves it.
#[derive(Debug, Default)]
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

    /// Rows put back as they were: from `top` again, then show the cursor.
    pub(super) fn restore(&mut self, top: usize) {
        self.top = top;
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

    /// Lay out a frame of `visible` body rows out of `len`; returns the
    /// first row to draw.
    pub(super) fn frame(&mut self, visible: usize, len: usize, cursor: usize) -> usize {
        let visible = visible.max(1);
        if visible < self.rows {
            self.reveal = true;
        }
        self.rows = visible;
        self.settle(cursor);
        self.top = self.top.min(len.saturating_sub(visible));
        self.top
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
