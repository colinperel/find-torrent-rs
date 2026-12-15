//! Rank and fit the controller's advertised, currently active bindings.

use super::presentation::{key_hints, line_width};
use ratatui::text::Line;

/// Ctrl+G takes the same Back step without waiting for an escape sequence.
pub(super) const BACK_KEYS: &str = "Ctrl+G/esc";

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
            CycleProtocol | CycleSort | ToggleHideLibrary => 1,
            History | OpenHistorySearch | OpenUpNext | ToggleSuspect | ToggleEnglishOnly => 2,
            ToggleGroup | CopyLink | OpenInfo => 3,
            ToggleFilterBar | SelectCursor => 4,
            ToggleSelect | Grab | FocusQuery => 5,
            CursorDown | ScrollUp | Retry | Submit | ShowOverlay | Select => 6,
            FocusNext | Help | Quit => 7,
            Back => 8,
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
    let render = |hints: &[Hint<'_>], short: bool| {
        key_hints(hints.iter().map(|hint| {
            (
                hint.key,
                if short {
                    hint.action.short().unwrap_or(hint.label)
                } else {
                    hint.label
                },
            )
        }))
    };
    let budget = width.saturating_sub(2);
    let full = render(&kept, false);
    if line_width(&full) <= budget {
        return full;
    }
    loop {
        let line = render(&kept, true);
        if line_width(&line) <= budget {
            return line;
        }
        let remove = kept
            .iter()
            .enumerate()
            .map(|(i, hint)| (hint.action.rank(), std::cmp::Reverse(i)))
            .min();
        let Some((_, std::cmp::Reverse(i))) = remove else {
            return line;
        };
        if kept.len() == 1 && kept[i].action == Action::Back && kept[i].label != "back" {
            kept[i].label = "back";
        } else {
            kept.remove(i);
        }
    }
}
