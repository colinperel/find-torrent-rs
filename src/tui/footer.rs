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
            back.key = "^g";
            back.label = "back";
        } else {
            kept.remove(i);
        }
    }
}
