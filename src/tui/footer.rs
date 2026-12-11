//! Rank and fit the controller's advertised, currently active bindings.

use super::presentation::{key_hints, line_width};
use ratatui::text::Line;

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
    History,
    OpenHistorySearch,
    OpenUpNext,
    CopyLink,
    OpenInfo,
    ToggleGroup,
    ToggleSelect,
    SelectAll,
    ClearSelection,
    Grab,
    ShowGrabLog,
    SelectCursor,
    ToggleFilterBar,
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
    const ESSENTIAL: u8 = 3;

    fn rank(self) -> u8 {
        use Action::*;
        match self {
            ShowGrabLog | SelectCursor | Browse | ToggleSuspect | CycleKind | CycleResolution
            | ResetFilters => 0,
            CycleProtocol | CycleSort | ToggleHideLibrary | ToggleEnglishOnly => 1,
            History | OpenHistorySearch | OpenUpNext | CopyLink | OpenInfo | ToggleSelect
            | SelectAll | ClearSelection | ToggleFilterBar => 2,
            _ => Self::ESSENTIAL,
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
    let budget = width.saturating_sub(2).max(1);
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
            .filter(|&(rank, _)| rank < Action::ESSENTIAL)
            .min();
        let Some((_, std::cmp::Reverse(i))) = remove else {
            return line;
        };
        kept.remove(i);
    }
}
