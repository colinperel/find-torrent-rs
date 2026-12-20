//! The displayed snapshot can lag the worker during coalescing. Only this
//! view owns its picks, fold overrides, cursor and rollback point. The search
//! controller keeps the underlying responses (including late schedules).
use super::scroll::RowScroll;
use crate::tui::{
    controls::CursorMove,
    rows::{CursorAnchor, RowModel, ViewState, keep_top},
    search::SearchController,
    state::{ResultRow, SessionState, TuiFilters},
    table_view::PreparedTable,
};

struct SavedView {
    generation: u64,
    rows: ViewState,
    cursor: Option<CursorAnchor>,
    scroll: RowScroll,
    details: bool,
}

pub(super) struct Results {
    pub(super) rows: RowModel,
    pub(super) cursor: usize,
    scroll: RowScroll,
    pub(super) details: bool,
    pub(super) table: Option<PreparedTable>,
    saved: Option<SavedView>,
}

impl Results {
    pub(super) fn new(rows: RowModel) -> Self {
        Self {
            rows,
            cursor: 0,
            scroll: RowScroll::default(),
            details: false,
            table: None,
            saved: None,
        }
    }

    /// Retrying or superseding an in-flight replacement must not save
    /// partial picks over the last completed view.
    pub(super) fn begin(&mut self, state: &SessionState) {
        match state {
            SessionState::Loaded(loaded) => {
                self.saved = Some(SavedView {
                    generation: loaded.generation,
                    rows: self.rows.take_view(),
                    cursor: self.rows.anchor(self.cursor),
                    scroll: self.scroll.clone(),
                    details: self.details,
                });
            }
            SessionState::Idle(_) => self.saved = None,
            _ => {}
        }
        self.reset();
    }

    fn reset(&mut self) {
        self.details = false;
        self.cursor = 0;
        self.scroll.reset();
        self.rows.reset_view();
        self.table = None;
    }

    /// Cancel, dismiss a failure, or install a cached episode. Recompute
    /// against today's filters, library and schedule before locating the
    /// saved listing. A different generation starts with a fresh view.
    pub(super) fn restore(&mut self, session: &SearchController, filters: &TuiFilters) {
        self.reset();
        let saved = self.saved.take().filter(|saved| {
            matches!(session.state(),
                SessionState::Loaded(loaded) if loaded.generation == saved.generation)
        });
        let anchor = saved.and_then(|saved| {
            self.rows.restore_view(saved.rows);
            self.details = saved.details;
            self.scroll = saved.scroll;
            saved.cursor
        });
        self.rows.derive(session.outcome(), filters);
        self.rows.reveal_anchor(anchor.as_ref());
        self.cursor = self.rows.anchor_index(anchor.as_ref());
    }

    pub(super) fn refresh(
        &mut self,
        session: &SearchController,
        filters: &TuiFilters,
        follow_top: bool,
    ) {
        if matches!(session.state(), SessionState::Loaded(_)) {
            self.saved = None;
        }
        let mut anchor = self.rows.anchor(self.cursor);
        if follow_top {
            anchor = keep_top(anchor, self.cursor);
        }
        self.rows.derive(session.outcome(), filters);
        self.rows.reveal_anchor(anchor.as_ref());
        self.reanchor(anchor);
    }

    fn reanchor(&mut self, anchor: Option<CursorAnchor>) {
        self.cursor = self.rows.anchor_index(anchor.as_ref());
        self.table = None;
        self.scroll.reset();
    }

    pub(super) fn current(&self) -> Option<&ResultRow> {
        self.rows.row(self.cursor)
    }

    pub(super) fn resize(&mut self, width_changed: bool) {
        // Preserve the resize contract: start at the top and reveal the
        // cursor, without rebuilding the rows or changing their identities.
        self.scroll.reset();
        if width_changed {
            self.table = None;
        }
    }

    pub(super) fn top(&self) -> usize {
        self.scroll.top()
    }

    pub(super) fn frame(&mut self, visible: usize) -> std::ops::Range<usize> {
        self.scroll.frame(visible, self.rows.len(), self.cursor)
    }

    fn set_cursor(&mut self, row: usize) -> bool {
        if self.cursor == row {
            return false;
        }
        self.cursor = row;
        self.scroll.follow();
        true
    }

    pub(super) fn wheel(&mut self, rows: isize) -> bool {
        let cursor = self.scroll.wheel(rows, self.rows.len(), self.cursor);
        self.set_cursor(cursor)
    }

    pub(super) fn move_cursor(&mut self, movement: CursorMove) -> bool {
        let last = self.rows.len().saturating_sub(1);
        let target = match movement {
            CursorMove::First => 0,
            CursorMove::Last => last,
            CursorMove::Relative(n) | CursorMove::HalfPage(n) | CursorMove::Page(n) => {
                self.cursor.saturating_add_signed(n).min(last)
            }
        };
        match movement {
            CursorMove::HalfPage(_) => self.scroll.show(self.cursor),
            CursorMove::Page(n) => self.scroll.scroll(n, self.rows.len(), self.cursor),
            _ => {}
        }
        self.set_cursor(target)
    }

    pub(super) fn toggle_group(&mut self) {
        let anchor = self.rows.anchor(self.cursor);
        if self.rows.toggle_group(self.cursor) {
            self.reanchor(anchor);
        }
    }

    pub(super) fn toggle_pick(&mut self) -> Option<usize> {
        let row = self.rows.row(self.cursor)?;
        if !row.release.can_grab() {
            return Some(row.position);
        }
        self.rows.set_selected(self.cursor, !row.selected);
        // Show the row we leave before stepping down. Don't scroll at the end.
        if self.cursor + 1 < self.rows.len() {
            self.scroll.show(self.cursor);
            self.set_cursor(self.cursor + 1);
        }
        self.table = None;
        None
    }

    pub(super) fn select_all(&mut self) -> usize {
        self.table = None;
        self.rows.select_all()
    }

    pub(super) fn clear_picks(&mut self) {
        self.rows.clear_marks();
        self.table = None;
        self.scroll.reset();
    }

    /// A batch may finish while its originating view is saved.
    pub(super) fn finish_picks(&mut self, picks: &[ResultRow]) -> bool {
        let had_marks = self.rows.has_marks();
        self.rows.finish_picks(picks);
        if let Some(saved) = &mut self.saved {
            saved.rows.finish_picks(picks);
        }
        self.table = None;
        had_marks && !self.rows.has_marks()
    }
}
