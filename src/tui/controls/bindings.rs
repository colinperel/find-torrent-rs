//! Scoped binding tables shared by dispatch and the footer.
use super::{Action, Context, Controls, CursorMove, choices::Local};
use crate::tui::{
    footer::{Action as HintAction, BACK_KEYS, Hint},
    layout::{ControlId, Focus},
    state::ModeFilters,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Clone, Copy)]
pub(super) enum Back {
    Dropdown,
    Filters,
    Query,
    Region,
    CancelSearch,
    RestoreResults,
    Details,
    UpNext,
}

impl Back {
    fn label(self) -> &'static str {
        match self {
            Self::Dropdown => "close dropdown",
            Self::Filters => "close filters",
            Self::Query => "leave box",
            Self::Region => "back",
            Self::CancelSearch => "cancel search",
            Self::RestoreResults => "restore results",
            Self::Details => "close details",
            Self::UpNext => "up next",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum RegionMove {
    Line(isize),
    Page(isize),
    First,
    Last,
}

impl RegionMove {
    pub fn apply(self, previous: usize, height: usize, max: usize) -> usize {
        match self {
            Self::Line(delta) => previous.saturating_add_signed(delta).min(max),
            Self::Page(direction) => previous
                .saturating_add_signed(direction * height.max(1).min(isize::MAX as usize) as isize)
                .min(max),
            Self::First => 0,
            Self::Last => max,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Effect {
    Retry,
    Details,
    Copy,
    Open,
    Group,
    Pick,
    SelectAll,
    ClearPicks,
    Grab,
    GrabLog,
    Rescan,
    Help,
    UpNext,
    Quit,
}

impl Effect {
    pub fn into_action(self) -> Action {
        match self {
            Self::Retry => Action::Retry,
            Self::Details => Action::ToggleDetails,
            Self::Copy => Action::CopyLink,
            Self::Open => Action::OpenInfo,
            Self::Group => Action::ToggleGroup,
            Self::Pick => Action::TogglePick,
            Self::SelectAll => Action::SelectAll,
            Self::ClearPicks => Action::ClearPicks,
            Self::Grab => Action::Grab,
            Self::GrabLog => Action::GrabLog,
            Self::Rescan => Action::RescanLibrary,
            Self::Help => Action::Help,
            Self::UpNext => Action::UpNext,
            Self::Quit => Action::Quit,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Escape,
    Back(Back),
    Effect(Effect),
    Move(CursorMove),
    Page(isize),
    FullPage(isize),
    Scroll(RegionMove),
    Tab(bool),
    FocusQuery,
    HistorySearch,
    Recall(bool),
    Submit,
    OpenDropdown,
    PickDropdown,
    ToggleCheckbox,
    Highlight(RegionMove),
    FilterBar,
    FocusTitle,
    Browse,
    Local(Local),
    BumpShow(isize),
}

#[derive(Clone, Copy)]
pub(super) struct Binding {
    pub code: KeyCode,
    pub mods: KeyModifiers,
    pub command: Command,
    hint: Option<Hint<'static>>,
}

macro_rules! binding {
    ($key:expr, $command:expr $(; $hint:ident, $key_display:expr, $label:literal)?) => {
        binding!(@with KeyModifiers::NONE, $key, $command $(; $hint, $key_display, $label)?)
    };
    (ctrl $key:literal, $command:expr $(; $hint:ident, $key_display:expr, $label:literal)?) => {
        binding!(@with KeyModifiers::CONTROL, Char($key), $command $(; $hint, $key_display, $label)?)
    };
    (@with $mods:expr, $key:expr, $command:expr $(; $hint:ident, $key_display:expr, $label:literal)?) => {
        Binding {
            code: $key, mods: $mods, command: $command,
            hint: binding!(@hint $($hint, $key_display, $label)?),
        }
    };
    (@hint $hint:ident, $key_display:expr, $label:literal) => {
        Some(Hint { action: HintAction::$hint, key: $key_display, label: $label })
    };
    (@hint) => { None };
}

use Command::{Effect as Run, Tab as Traverse, *};
use KeyCode::*;

const QUIT_SHORTCUTS: &[Binding] = &[
    binding!(ctrl 'q', Run(Effect::Quit); Quit, "Ctrl+Q", "quit"),
    binding!(ctrl 'c', Run(Effect::Quit)),
];
const SCREEN: &[Binding] = &[
    binding!(Esc, Escape; Back, BACK_KEYS, "back"),
    binding!(ctrl 'r', HistorySearch; OpenHistorySearch, "Ctrl+R", "history"),
    binding!(ctrl 'n', Run(Effect::UpNext); OpenUpNext, "Ctrl+N", "up next"),
    binding!(KeyCode::Tab, Traverse(true); FocusNext, "Tab", "next"),
    binding!(BackTab, Traverse(false)),
];
const NON_EDITING: &[Binding] = &[
    binding!(Char('/'), FocusQuery; FocusQuery, "/", "search"),
    binding!(Char('?'), Run(Effect::Help); Help, "?", "help"),
];
const QUERY: &[Binding] = &[
    binding!(Enter, Submit; Submit, "Enter", "search"),
    binding!(Up, Recall(true); History, "↑↓", "recall"),
    binding!(Down, Recall(false)),
];
const CATEGORIES: &[Binding] = &[
    binding!(Enter, Submit; Submit, "Enter", "search"),
    binding!(Down, OpenDropdown; ShowOverlay, "↓", "categories"),
    binding!(Up, OpenDropdown),
];
const INDEXER: &[Binding] = &[
    binding!(Enter, Submit; Submit, "Enter", "search"),
    binding!(Down, OpenDropdown; ShowOverlay, "↓", "indexers"),
    binding!(Up, OpenDropdown),
    binding!(Char(' '), OpenDropdown),
];
const LOCAL_SELECT: &[Binding] = &[
    binding!(Enter, OpenDropdown; ShowOverlay, "Enter", "open"),
    binding!(Down, OpenDropdown),
    binding!(Up, OpenDropdown),
    binding!(Char(' '), OpenDropdown),
];
const LOCAL_CHECKBOX: &[Binding] = &[
    binding!(Char(' '), ToggleCheckbox; Select, "Space", "toggle"),
    binding!(Enter, ToggleCheckbox),
];
const DROPDOWN: &[Binding] = &[
    binding!(Enter, PickDropdown; Select, "Enter", "pick"),
    binding!(Up, Highlight(RegionMove::Line(-1))),
    binding!(Down, Highlight(RegionMove::Line(1)); CursorDown, "↑↓", "highlight"),
    binding!(PageUp, Highlight(RegionMove::Page(-1))),
    binding!(PageDown, Highlight(RegionMove::Page(1))),
    binding!(Home, Highlight(RegionMove::First)),
    binding!(End, Highlight(RegionMove::Last)),
];
const QUIT: &[Binding] = &[binding!(Char('q'), Run(Effect::Quit); Quit, "q", "quit")];
const BODY: &[Binding] = &[
    binding!(Char('A'), Run(Effect::ClearPicks); ClearSelection, "A", "clear picks"),
    binding!(Char('r'), Run(Effect::Retry); Retry, "r", "retry"),
    binding!(Char('d'), Run(Effect::Grab); Grab, "d", "review row"),
    binding!(Char('D'), Run(Effect::GrabLog); ShowGrabLog, "D", "grab log"),
    binding!(Char('0'), Local(super::choices::Local::Reset); ResetFilters, "0", "reset"),
    binding!(Char('L'), Run(Effect::Rescan)),
    binding!(Char('p'), Local(super::choices::Local::Protocol); CycleProtocol, "p", "protocol"),
    binding!(Char('s'), Local(super::choices::Local::Sort); CycleSort, "s", "sort"),
    binding!(Char('l'), Local(super::choices::Local::HideLibrary); ToggleHideLibrary, "l", "hide owned"),
    binding!(Char('x'), Local(super::choices::Local::HideSuspect); ToggleSuspect, "x", "suspect"),
    binding!(Char('e'), Local(super::choices::Local::English); ToggleEnglishOnly, "e", "English"),
    binding!(Char('m'), Local(super::choices::Local::Kind); CycleKind, "m", "kind"),
    binding!(Char('v'), Local(super::choices::Local::Resolution); CycleResolution, "v", "resolution"),
    binding!(Char('t'), Local(super::choices::Local::Season)),
    binding!(Char('f'), FilterBar; ToggleFilterBar, "f", "filters"),
    binding!(ctrl 'f', FocusTitle),
    binding!(Char('b'), Browse; Browse, "b", "browse"),
];
const RESULTS: &[Binding] = &[
    binding!(Char('j'), Move(CursorMove::Relative(1))),
    binding!(Char('k'), Move(CursorMove::Relative(-1))),
    binding!(Down, Move(CursorMove::Relative(1)); CursorDown, "↑↓", "move"),
    binding!(Up, Move(CursorMove::Relative(-1))),
    binding!(Char('g'), Move(CursorMove::First)),
    binding!(Char('G'), Move(CursorMove::Last)),
    binding!(Home, Move(CursorMove::First)),
    binding!(End, Move(CursorMove::Last)),
    binding!(PageUp, FullPage(-1)),
    binding!(PageDown, FullPage(1)),
    binding!(ctrl 'd', Page(1)),
    binding!(ctrl 'u', Page(-1)),
    binding!(Char('z'), Run(Effect::Group); ToggleGroup, "z", "expand"),
    binding!(Char(' '), Run(Effect::Pick); ToggleSelect, "Space", "pick"),
    binding!(Char('a'), Run(Effect::SelectAll); SelectAll, "a", "pick all"),
    binding!(Enter, Run(Effect::Details); SelectCursor, "Enter", "details"),
    binding!(Char('c'), Run(Effect::Copy); CopyLink, "c", "copy link"),
    binding!(Char('o'), Run(Effect::Open); OpenInfo, "o", "open"),
    binding!(Char('+'), BumpShow(1)),
    binding!(Char('='), BumpShow(1)),
    binding!(Char('-'), BumpShow(-1)),
    binding!(Char('_'), BumpShow(-1)),
];
const REGION: &[Binding] = &[
    binding!(Up, Scroll(RegionMove::Line(-1)); ScrollUp, "↑↓", "scroll"),
    binding!(Down, Scroll(RegionMove::Line(1))),
    binding!(PageUp, Scroll(RegionMove::Page(-1))),
    binding!(PageDown, Scroll(RegionMove::Page(1))),
    binding!(Home, Scroll(RegionMove::First)),
    binding!(End, Scroll(RegionMove::Last)),
];

pub fn is_quit_shortcut(key: &KeyEvent) -> bool {
    logical_key(key).is_some_and(|(code, mods)| {
        QUIT_SHORTCUTS
            .iter()
            .any(|b| (b.code, b.mods) == (code, mods))
    })
}

/// The key every binding in the TUI matches: a crossterm key event's code and
/// modifiers, compared exactly, after the few rewrites that let a legacy
/// terminal's bytes name the key Textual names. `None` for a key release.
/// The controls tests' `WIRE` table compares recorded events to Textual;
/// on Unix a bare ESC is held by the fullscreen decoder, not bound here.
///
/// - A legacy capital (`D` arrives as `D` + Shift) is the key `D`. An
///   explicitly shifted lowercase letter (kitty `CSI 100;2u`, `d` + Shift)
///   stays Shift+d, which no binding names.
/// - Shift+Tab is BackTab, whichever way the terminal encodes it.
/// - A legacy `\x08` (`h` + Ctrl) is Backspace.
/// - Ctrl+Shift with a capital is the lowercase chord (`CSI 65;6u` is
///   Ctrl+Shift+a).
///
/// Every other modifier and case stays, so Alt+q is not `q` and Shift+Delete
/// is not Delete. Some encodings produce identical key events, and those
/// cannot all match Textual: `D` + Shift is legacy `D` and also `CSI 68;2u`
/// (Textual's shift+d); a bare capital is `CSI 68u` (Textual's `d`) and also
/// the shifted alternate `CSI 100:68;2u`; Ctrl with a capital is `CSI 81;5u`
/// (Textual's ctrl+q) and also Ctrl+Shift's alternate `CSI 113:81;6u`. The
/// legacy reading wins where there is one. Bindings match the decoded event,
/// not the wire bytes: if the decoder delivers an unmodified lowercase `y`,
/// it can confirm a grab, even when the terminal sent extra key metadata.
pub(crate) fn logical_key(key: &KeyEvent) -> Option<(KeyCode, KeyModifiers)> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let (code, mods) = (key.code, key.modifiers);
    let ctrl_shift = KeyModifiers::CONTROL.union(KeyModifiers::SHIFT);
    Some(match (code, mods) {
        (Char(c), KeyModifiers::SHIFT) if c.is_uppercase() => (code, KeyModifiers::NONE),
        (KeyCode::Tab | BackTab, KeyModifiers::SHIFT) => (BackTab, KeyModifiers::NONE),
        (Char('h'), KeyModifiers::CONTROL) => (Backspace, KeyModifiers::NONE),
        (Char(c), m) if m == ctrl_shift && c.is_uppercase() => (Char(c.to_ascii_lowercase()), m),
        _ => (code, mods),
    })
}

impl Controls {
    /// Only advertise shortcuts that actually dispatch in this focus.
    pub(in crate::tui) fn local_key(&self, filter: super::Local) -> Option<char> {
        self.bindings()
            .find_map(|binding| match (binding.code, binding.command) {
                (Char(key), Local(action)) if action == filter => Some(key),
                _ => None,
            })
    }

    pub(super) fn bindings(&self) -> impl Iterator<Item = Binding> {
        let mut groups: [&[Binding]; 3] = [&[]; 3];
        let can_quit_with_q = matches!(
            self.focus,
            Focus::Results | Focus::Pane | Focus::Details | Focus::Status
        );
        if self.dropdown.is_some() {
            groups[0] = DROPDOWN;
        } else {
            groups = match self.focus {
                Focus::Query => [QUERY, &[], &[]],
                Focus::Control(ControlId::Categories) => [CATEGORIES, &[], &[]],
                Focus::Control(
                    ControlId::MinSeeders | ControlId::MaxSize | ControlId::TitleContains,
                ) => [&[], &[], &[]],
                Focus::Control(ControlId::Indexer) => [INDEXER, NON_EDITING, &[]],
                Focus::Control(id) if id.is_checkbox() => [LOCAL_CHECKBOX, NON_EDITING, &[]],
                Focus::Control(_) => [LOCAL_SELECT, NON_EDITING, &[]],
                Focus::Results => [RESULTS, BODY, NON_EDITING],
                Focus::Pane => [BODY, NON_EDITING, &[]],
                Focus::Details | Focus::Status => [REGION, NON_EDITING, &[]],
            };
        }
        let quit = if can_quit_with_q { QUIT } else { &[] };
        groups
            .into_iter()
            .chain([SCREEN, quit, QUIT_SHORTCUTS])
            .flatten()
            .copied()
    }

    /// Resolve a binding once for both dispatch and hints. Some effective
    /// actions are deliberately unadvertised (e.g. p before results exist).
    pub(super) fn active(
        &self,
        binding: Binding,
        context: &Context<'_>,
        filters: &ModeFilters,
    ) -> Option<(Command, Option<Hint<'static>>)> {
        let mut command = binding.command;
        let mut hint = binding.hint;
        let label = match command {
            Escape => {
                let step = self.back_step(context)?;
                command = Back(step);
                Some(step.label())
            }
            Submit
                if self.focus == Focus::Query
                    && self.query.value().trim().is_empty()
                    && !self.categories.value().trim().is_empty() =>
            {
                Some("browse")
            }
            Submit if self.focus != Focus::Query && self.categories_submit_browses() => {
                Some("browse")
            }
            Run(effect) => match effect {
                Effect::ClearPicks if !context.real_rows && !context.has_marks => return None,
                Effect::Details | Effect::Pick | Effect::SelectAll if !context.real_rows => {
                    return None;
                }
                Effect::Group => Some(if context.group_expanded? {
                    "collapse"
                } else {
                    "expand"
                }),
                Effect::Copy if !(context.real_rows && context.can_copy) => {
                    return None;
                }
                Effect::Open => {
                    if !(context.real_rows && context.can_open) {
                        return None;
                    }
                    Some(if context.remote_session {
                        "copy page"
                    } else {
                        "open"
                    })
                }
                Effect::Grab => {
                    if context.grab_running {
                        Some("progress")
                    } else if context.real_rows && self.focus == Focus::Results {
                        None
                    } else {
                        return None;
                    }
                }
                Effect::GrabLog if !context.has_grab_log => {
                    hint = None;
                    None
                }
                Effect::Retry => {
                    if context.searching {
                        return None;
                    }
                    if !context.retry_failed {
                        hint = None;
                    }
                    None
                }
                Effect::UpNext
                    if !context.up_next_available
                        || self.dropdown.is_some()
                        || !matches!(self.focus, Focus::Query | Focus::Results | Focus::Pane) =>
                {
                    hint = None;
                    None
                }
                Effect::Quit
                    if binding.mods == KeyModifiers::CONTROL
                        && matches!(
                            self.focus,
                            Focus::Results | Focus::Pane | Focus::Details | Focus::Status
                        ) =>
                {
                    hint = None;
                    None
                }
                _ => None,
            },
            Move(_) | Page(_) | FullPage(_) if !context.real_rows => return None,
            HistorySearch if !matches!(self.focus, Focus::Query | Focus::Results | Focus::Pane) => {
                hint = None;
                None
            }
            Traverse(true) if self.dropdown.is_none() => match self.focus {
                Focus::Control(_) | Focus::Details | Focus::Status => None,
                Focus::Results | Focus::Pane if self.viewport.details_max_scroll > 0 => {
                    Some("details")
                }
                Focus::Results | Focus::Pane if self.viewport.status_max_scroll > 0 => {
                    Some("status")
                }
                _ => {
                    hint = None;
                    None
                }
            },
            Traverse(_) => {
                hint = None;
                None
            }
            Local(local) => {
                let show = match local {
                    super::choices::Local::Protocol
                    | super::choices::Local::Sort
                    | super::choices::Local::HideLibrary
                    | super::choices::Local::Resolution => context.releases,
                    super::choices::Local::HideSuspect => context.suspect_rows,
                    super::choices::Local::English => context.foreign_rows,
                    super::choices::Local::Kind => context.packs_and_episodes,
                    super::choices::Local::Season => false,
                    super::choices::Local::Reset => {
                        if !filters.is_modified() {
                            return None;
                        }
                        true
                    }
                };
                if !show {
                    hint = None;
                    None
                } else if matches!(local, super::choices::Local::HideLibrary)
                    && filters.live().hide_in_library
                {
                    Some("show owned")
                } else {
                    None
                }
            }
            _ => None,
        };
        if let (Some(hint), Some(label)) = (&mut hint, label) {
            hint.label = label;
        }
        Some((command, hint))
    }

    fn back_step(&self, context: &Context<'_>) -> Option<Back> {
        if self.dropdown.is_some() {
            return Some(Back::Dropdown);
        }
        match self.focus {
            Focus::Control(_) => Some(Back::Filters),
            Focus::Query => Some(Back::Query),
            Focus::Details | Focus::Status => Some(Back::Region),
            Focus::Results | Focus::Pane if context.searching => Some(Back::CancelSearch),
            Focus::Results | Focus::Pane if context.can_restore => Some(Back::RestoreResults),
            Focus::Results | Focus::Pane if self.filter_bar => Some(Back::Filters),
            Focus::Results | Focus::Pane if context.details_open && context.real_rows => {
                Some(Back::Details)
            }
            Focus::Results | Focus::Pane if context.return_to_up_next => Some(Back::UpNext),
            _ => None,
        }
    }
}
