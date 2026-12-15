//! Rank and fit the controller's advertised, currently active bindings.

use super::presentation::{line_width, spaced_key_hints};
use ratatui::text::Line;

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
    ToggleSelect,
    Grab,
    ToggleFilterBar,
    ToggleGroup,
    History,
    OpenHistorySearch,
    OpenUpNext,
    CopyLink,
    OpenInfo,
    SelectAll,
    ClearSelection,
    ShowGrabLog,
    Browse,
    CycleProtocol,
    CycleSort,
    ToggleHideLibrary,
    ToggleSuspect,
    ToggleEnglishOnly,
    CycleKind,
    CycleResolution,
    ResetFilters,
    FocusQuery,
    FocusNext,
    Help,
    Quit,
}

impl Action {
    fn rank(self) -> u8 {
        use Action::*;
        match self {
            ShowGrabLog | SelectAll | ClearSelection | Browse | CycleKind | CycleResolution
            | ResetFilters => 0,
            CycleProtocol | CycleSort | ToggleHideLibrary | History => 1,
            OpenHistorySearch | OpenUpNext | ToggleSuspect | ToggleEnglishOnly => 2,
            ToggleGroup | CopyLink | OpenInfo => 3,
            ToggleFilterBar | SelectCursor => 4,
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
    let full = render(&kept, "  ");
    if line_width(&full) <= budget {
        return full;
    }
    for hint in &mut kept {
        hint.label = hint.action.short().unwrap_or(hint.label);
    }
    loop {
        let line = render(&kept, "  ");
        let used = line_width(&line);
        if used <= budget {
            return line;
        }
        // At 80 columns all core result hints fit with full key names if
        // the gap shrinks by one cell. Keep the keys bold in either case.
        if used - budget < kept.len() {
            return render(&kept, " ");
        }
        let remove = kept
            .iter()
            .enumerate()
            .map(|(i, hint)| (hint.action.rank(), std::cmp::Reverse(i)))
            .min();
        let Some((rank, std::cmp::Reverse(i))) = remove else {
            return line;
        };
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
