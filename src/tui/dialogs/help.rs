//! The keyboard reference: grouped shortcuts, side by side when both
//! columns fit and stacked otherwise.

use crossterm::event::KeyCode;
use ratatui::{
    layout::Rect,
    text::{Line, Span},
};

use super::chrome::{Scroll, Sheet, SheetSpec, default_width};
use crate::formatting::cell_len;
use crate::tui::footer::BACK_KEYS;
use crate::tui::presentation::{
    ACCENT, BOLD, GRABBED_GLYPH, LIB_GLYPH, NOT_GRABBABLE_GLYPH, SELECTED_GLYPH, SUSPECT_GLYPH,
    key_hints, line_width, wrap_text,
};

/// Cells between the two columns of groups.
const COLUMN_GAP: usize = 3;
/// Cells between a key and its label.
const KEY_GAP: usize = 2;

type Group = (&'static str, &'static [(&'static str, &'static str)]);

const WORKFLOW: [Group; 3] = [
    (
        "Search & browse",
        &[
            ("/", "Focus query; Enter searches"),
            ("b", "Browse by category"),
            ("↑↓", "Recall matching queries in input"),
            ("Ctrl+R", "Search query history"),
            ("Ctrl+N", "Up Next for running shows"),
            ("↓", "Pick category or indexer in field"),
            ("r", "Retry or repeat request"),
        ],
    ),
    (
        "Navigate results",
        &[
            ("j/↓ · k/↑", "Move down / up"),
            ("g/G", "First / last row"),
            ("Ctrl+D/Ctrl+U", "Half page down / up"),
            ("+/= · -/_", "Show more / fewer rows"),
            ("z", "Expand/fold versions or packs"),
            ("Enter", "Full title and details"),
            ("c", "Copy download link"),
            ("o", "Open page (SSH: copy)"),
            ("Tab", "Next field or scrollable pane"),
        ],
    ),
    (
        "Pick & grab",
        &[
            ("Space", "Toggle pick and move down"),
            ("a/A", "Pick shown rows / clear picks"),
            ("d", "Review picks or row; show progress"),
            ("y/n", "Confirm / cancel grab"),
            ("D", "Open session grab log"),
        ],
    ),
];

const REFERENCE: [Group; 3] = [
    (
        "Filter & sort",
        &[
            ("f", "Open or close filters"),
            ("Ctrl+F", "Filter visible titles"),
            ("p", "Change protocol"),
            ("s", "Cycle sorts incl. Season"),
            ("l", "Hide or show owned releases"),
            ("L", "Rescan libraries"),
            ("x", "Hide or show suspect releases"),
            ("e", "Toggle English-only results"),
            ("t", "All seasons / query season"),
            ("m", "All kinds / packs / episodes"),
            ("v", "Cycle resolution"),
            ("0", "Restore launch filters"),
        ],
    ),
    (
        "General",
        &[
            ("?", "Show help"),
            (BACK_KEYS, "Back (Ctrl+G is immediate)"),
            ("q", "Quit from results"),
            ("Ctrl+Q/Ctrl+C", "Quit, including while typing"),
        ],
    ),
    (
        "Row marks",
        &[
            (SELECTED_GLYPH, "Picked"),
            (LIB_GLYPH, "Owned"),
            (GRABBED_GLYPH, "Grabbed"),
            (SUSPECT_GLYPH, "Suspect"),
            ("▸", "▸3 counts the shown row and two more"),
            ("+", "+E: folded group includes extras"),
            (NOT_GRABBABLE_GLYPH, "Not grabbable"),
        ],
    ),
];

fn group_width((heading, rows): &Group) -> usize {
    let keys = rows.iter().map(|(key, _)| cell_len(key)).max().unwrap_or(0);
    let labels = rows
        .iter()
        .map(|(_, label)| cell_len(label))
        .max()
        .unwrap_or(0);
    cell_len(heading).max(keys + KEY_GAP + labels)
}

/// One column of groups, each followed by a blank line unless `last_blank`
/// is false for the final one.
fn column(groups: &[Group], width: usize, last_blank: bool) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (index, (heading, rows)) in groups.iter().enumerate() {
        // A line style would also apply to the gap and the other column.
        lines.push(Line::from(Span::styled(*heading, ACCENT.patch(BOLD))));
        let keys = rows.iter().map(|(key, _)| cell_len(key)).max().unwrap_or(0);
        let label_width = width.saturating_sub(keys + KEY_GAP).max(1);
        for (key, label) in rows.iter() {
            let pad = " ".repeat(keys - cell_len(key) + KEY_GAP);
            for (n, part) in wrap_text(&Line::raw(*label), label_width)
                .into_iter()
                .enumerate()
            {
                let mut line = if n == 0 {
                    Line::from(vec![Span::styled(*key, BOLD), Span::raw(pad.clone())])
                } else {
                    Line::raw(" ".repeat(keys + KEY_GAP))
                };
                line.spans.extend(part.spans);
                lines.push(line);
            }
        }
        if last_blank || index + 1 < groups.len() {
            lines.push(Line::default());
        }
    }
    lines
}

/// Rich's `ratio_distribute`: split `total` in proportion to `ratios`.
fn ratio_distribute(total: usize, ratios: &[usize]) -> Vec<usize> {
    let mut total_ratio: usize = ratios.iter().sum();
    let mut remaining = total;
    ratios
        .iter()
        .map(|&ratio| {
            let part = if total_ratio > 0 {
                (ratio * remaining).div_ceil(total_ratio)
            } else {
                remaining
            };
            total_ratio -= ratio;
            remaining -= part;
            part
        })
        .collect()
}

/// The keymap at `width` cells.
pub fn help_keymap(width: usize) -> Vec<Line<'static>> {
    let left = WORKFLOW.iter().map(group_width).max().unwrap_or(0);
    let right = REFERENCE.iter().map(group_width).max().unwrap_or(0);
    if left + COLUMN_GAP + right > width {
        let mut lines = column(&WORKFLOW, width, true);
        lines.extend(column(&REFERENCE, width, false));
        return lines;
    }
    // The columns grow, gap included, to fill the width.
    let widths = [left + COLUMN_GAP, right];
    let extra = ratio_distribute(width - left - COLUMN_GAP - right, &widths);
    let left_cells = widths[0] + extra[0];
    let workflow = column(&WORKFLOW, left, false);
    let reference = column(&REFERENCE, right, false);
    (0..workflow.len().max(reference.len()))
        .map(|row| {
            let mut line = workflow.get(row).cloned().unwrap_or_default();
            let used = line_width(&line);
            line.push_span(" ".repeat(left_cells.saturating_sub(used)));
            if let Some(more) = reference.get(row) {
                line.spans.extend(more.spans.iter().cloned());
            }
            line
        })
        .collect()
}

/// The help dialog. Its scroll area has focus; `?`, Esc, `q` and Enter close.
#[derive(Default)]
pub struct Help {
    scroll: Scroll,
}

impl Help {
    pub(super) fn sheet(&self, screen: Rect) -> Sheet {
        let width = default_width(screen.width);
        let layout = |scrolls: bool| {
            let mut title = Line::from(Span::styled("Keyboard shortcuts", BOLD));
            title.push_span("   ");
            let hints = scrolls
                .then_some(("↑↓", "scroll"))
                .into_iter()
                .chain([(BACK_KEYS, "close")]);
            title.spans.extend(key_hints(hints).spans);
            let mut spec = SheetSpec {
                width,
                pad: (1, 1),
                gutter: false,
                title: Vec::new(),
                body_cap: usize::MAX,
                footer: Vec::new(),
            };
            spec.title = wrap_text(&title, spec.content_width());
            spec.layout(screen, |w| {
                let mut body = vec![Line::default()];
                body.extend(help_keymap(w));
                body
            })
        };
        // Don't let a wrapping scroll hint create its own overflow.
        let sheet = layout(false);
        if sheet.body_len() > sheet.body_rows() {
            layout(true)
        } else {
            sheet
        }
    }

    /// `true` when the key closes the dialog.
    pub(super) fn key(&mut self, code: KeyCode, screen: Rect) -> bool {
        if matches!(
            code,
            KeyCode::Char('?' | 'q') | KeyCode::Esc | KeyCode::Enter
        ) {
            return true;
        }
        let sheet = self.sheet(screen);
        self.scroll.key(code, sheet.body_rows(), sheet.body_len());
        false
    }

    pub(super) fn scroll_mut(&mut self) -> &mut Scroll {
        &mut self.scroll
    }
}
