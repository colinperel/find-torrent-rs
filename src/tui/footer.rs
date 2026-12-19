//! Rank and fit the controller's advertised, currently active bindings.

use super::presentation::{MUTED, line_width, spaced_key_hints};
use ratatui::text::{Line, Span};

/// Ctrl+G takes the same Back step without waiting for an escape sequence.
pub(super) const BACK_KEYS: &str = "Ctrl+G/Esc";

/// Declaration order is display order, independent of priority under pressure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    ScrollUp,
    Retry,
    Submit,
    ShowOverlay,
    Select,
    CursorDown,
    Back,
    SelectCursor,
    ToggleGroup,
    ToggleSelect,
    SelectAll,
    ClearSelection,
    Grab,
    ShowGrabLog,
    CopyLink,
    OpenInfo,
    FocusQuery,
    Browse,
    ToggleFilterBar,
    CycleProtocol,
    CycleSort,
    ToggleHideLibrary,
    ToggleSuspect,
    ToggleEnglishOnly,
    CycleKind,
    CycleResolution,
    ResetFilters,
    History,
    OpenHistorySearch,
    OpenUpNext,
    FocusNext,
    Help,
    Quit,
}

impl Action {
    pub(super) fn on_filter_line(self) -> bool {
        (Self::CycleProtocol..=Self::CycleResolution).contains(&self)
    }

    fn group(self) -> u8 {
        if self < Self::FocusQuery {
            0
        } else if self < Self::History {
            1
        } else {
            2
        }
    }

    fn rank(self) -> u8 {
        use Action::*;
        match self {
            ShowGrabLog | SelectAll | Browse | CycleKind | CycleResolution | ResetFilters => 0,
            ClearSelection | CycleProtocol | CycleSort | ToggleHideLibrary | History => 1,
            OpenHistorySearch | OpenUpNext | ToggleSuspect | ToggleEnglishOnly => 2,
            CopyLink => 3,
            OpenInfo | ToggleGroup | ToggleFilterBar | SelectCursor => 4,
            FocusNext => 5,
            Help => 6,
            CursorDown | ScrollUp | Retry | Submit | ShowOverlay | Select | ToggleSelect | Grab
            | FocusQuery => 7,
            Quit => 8,
            Back => 9,
        }
    }

    fn short(self) -> Option<&'static str> {
        use Action::*;
        match self {
            CopyLink => Some("copy"),
            CycleProtocol => Some("proto"),
            ToggleHideLibrary => Some("owned"),
            CycleResolution => Some("res"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint<'a> {
    pub action: Action,
    pub key: &'a str,
    pub label: &'a str,
}

pub fn fit(hints: &[Hint<'_>], width: usize) -> Line<'static> {
    let mut kept = hints.to_vec();
    kept.sort_by_key(|hint| hint.action);
    kept.dedup_by_key(|hint| hint.action);
    let render = |hints: &[Hint<'_>], gap| {
        spaced_key_hints(hints.iter().map(|hint| (hint.key, hint.label)), gap)
    };
    let budget = width.saturating_sub(2);
    let grouped = |hints: &[Hint<'_>], gap| {
        let mut line = Line::default();
        for group in hints.chunk_by(|a, b| a.action.group() == b.action.group()) {
            if !line.spans.is_empty() {
                line.push_span(Span::styled(" │ ", MUTED));
            }
            line.spans.extend(render(group, gap).spans);
        }
        line
    };
    let full = grouped(&kept, "  ");
    if line_width(&full) <= budget {
        return full;
    }
    for hint in &mut kept {
        hint.label = hint.action.short().unwrap_or(hint.label);
    }
    loop {
        let line = render(&kept, "  ");
        let used = line_width(&line);
        // Spend spare cells on separators before widening individual gaps.
        if used.saturating_sub(kept.len().saturating_sub(1)) <= budget {
            for gap in ["  ", " "] {
                let divided = grouped(&kept, gap);
                if line_width(&divided) <= budget {
                    return divided;
                }
            }
            return if used <= budget {
                line
            } else {
                render(&kept, " ")
            };
        }
        let remove = kept
            .iter()
            .enumerate()
            .map(|(i, hint)| (hint.action.rank(), std::cmp::Reverse(i)))
            .min();
        let Some((rank, std::cmp::Reverse(i))) = remove else {
            return line;
        };
        // Keep the number of versions until it would cost a row action.
        if rank >= Action::CopyLink.rank()
            && let Some(group) = kept.iter_mut().find(|h| h.action == Action::ToggleGroup)
            && let Some((verb, _)) = group.label.split_once(' ')
        {
            group.label = verb;
            continue;
        }
        // Keep the specific Back step ahead of optional shortcuts, but
        // shorten it before it costs a navigation or workflow hint.
        if rank >= Action::FocusNext.rank()
            && let Some(back) = kept
                .iter_mut()
                .find(|hint| hint.action == Action::Back && hint.key == BACK_KEYS)
        {
            if back.label == "back" {
                back.key = "Ctrl+G";
            } else {
                back.label = "back";
            }
        } else {
            kept.remove(i);
        }
    }
}
