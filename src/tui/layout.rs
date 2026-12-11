//! Main-screen row budgets and geometry; rendering has no session effects.

mod render;
#[cfg(test)]
mod tests;
pub(crate) use render::input_line;
pub use render::{Body, Control, ControlId, Controls, Dropdown, Focus, Input, View, render};

use ratatui::layout::Rect;

pub const DETAILS_ROWS: usize = 6;
pub const TABLE_MIN_ROWS: usize = 2;
pub const DEFAULT_FILTER_BAR_ROWS: usize = 6;
pub const STATUS_MIN_ROWS: usize = 2;

/// Requested height of a status pane, including its separator row.
pub fn status_rows_needed(wrapped_lines: usize, tall: bool) -> usize {
    if wrapped_lines == 0 {
        return 0;
    }
    let floor = if tall { 6 } else { STATUS_MIN_ROWS };
    wrapped_lines.saturating_add(1).max(floor)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutInputs {
    pub height: usize,
    pub splash: bool,
    pub filter_bar_open: bool,
    pub has_filter_chips: bool,
    pub has_show_status: bool,
    pub show_selection: bool,
    pub details_requested: bool,
    /// Includes the rule, zero when hidden.
    pub status_rows_needed: usize,
    /// Wrapped lines plus the rule.
    pub details_rows: usize,
    pub filter_bar_rows: usize,
}
impl Default for LayoutInputs {
    fn default() -> Self {
        Self {
            height: 0,
            splash: false,
            filter_bar_open: false,
            has_filter_chips: false,
            has_show_status: false,
            show_selection: false,
            details_requested: false,
            status_rows_needed: 0,
            details_rows: DETAILS_ROWS,
            filter_bar_rows: DEFAULT_FILTER_BAR_ROWS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutPlan {
    pub filter_chips_visible: bool,
    pub show_status_visible: bool,
    pub selection_rows: usize,
    pub chrome_rows: usize,
    pub details_rows: usize,
    pub status_rows: usize,
    pub default_body_rows: usize,
}

/// Keep the header and one result before optional chips, show status, or
/// details. A visible status keeps its rule and one line at short heights.
pub fn compute_layout(input: LayoutInputs) -> LayoutPlan {
    let regular = 4 + if input.filter_bar_open {
        input.filter_bar_rows
    } else {
        0
    };
    let selection_rows = if input.height >= regular + TABLE_MIN_ROWS + 2 {
        2
    } else {
        1
    };
    let selection = if input.show_selection {
        selection_rows
    } else {
        0
    };
    let status_floor = input.status_rows_needed.min(STATUS_MIN_ROWS);
    let optional = input
        .height
        .saturating_sub(regular + selection + TABLE_MIN_ROWS + status_floor);
    let filter_chips_visible = !input.splash && input.has_filter_chips && optional > 0;
    let show_status_visible =
        !input.splash && input.has_show_status && optional > usize::from(filter_chips_visible);
    let chrome_rows = regular - usize::from(input.splash)
        + selection
        + usize::from(filter_chips_visible)
        + usize::from(show_status_visible);
    let room = input.height.saturating_sub(chrome_rows + TABLE_MIN_ROWS);
    let details_room = room.saturating_sub(status_floor);
    let details_rows = if input.details_requested && details_room >= DETAILS_ROWS {
        input.details_rows.min(details_room)
    } else {
        0
    };
    let status_rows = input
        .status_rows_needed
        .min(status_floor.max(room - details_rows));
    let default_body_rows = input
        .height
        .saturating_sub(chrome_rows + details_rows + status_rows + 1)
        .max(1);
    LayoutPlan {
        filter_chips_visible,
        show_status_visible,
        selection_rows,
        chrome_rows,
        details_rows,
        status_rows,
        default_body_rows,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenLayout {
    pub header: Rect,
    pub query: Rect,
    pub chips: Rect,
    pub controls: Rect,
    pub show_status: Rect,
    pub summary: Rect,
    pub body: Rect,
    pub details: Rect,
    pub selection: Rect,
    pub status: Rect,
    pub footer: Rect,
    pub dropdown: Rect,
    /// Visible overlay options, excluding border rows. Zero when closed or clipped out.
    pub dropdown_rows: usize,
    /// The auto row cap is unaffected by which row's details are requested.
    pub default_body_rows: usize,
    pub table_body_rows: usize,
    pub details_max_scroll: usize,
    pub status_max_scroll: usize,
}
