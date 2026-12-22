//! Main-screen controls: focus, drafts, and the effects of terminal input.

mod bindings;
mod choices;
mod input;
#[cfg(test)]
mod tests;

use crate::{
    models::{InvalidToken, Magnitude, ProtocolFilter, SortOrder, category_ids_with},
    python::python_strip,
    titles::casefold,
};
use crossterm::event::{Event, KeyCode};

use super::{
    footer::Hint,
    history::QueryHistory,
    layout::{Control, ControlId, Controls as LayoutControls, Dropdown, Focus, Input},
    presentation::lossless_size,
    state::{ModeFilters, SearchRequest, TuiFilters, parse_min_seeders_text, parse_size_text},
};
use bindings::Command;
use choices::DropdownState;
pub(super) use choices::{Local, resolution_label};
pub(crate) use input::Edit;

pub use bindings::is_quit_shortcut;
pub(crate) use bindings::logical_key;

pub const BROWSE_PROMPT: &str =
    "browse: pick categories (movies, tv, music, apps, games or ids) — Enter runs it";
const SHOW_BUMP: isize = 20;

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// No app-level effect; local view state may still have changed.
    Noop,
    Search(SearchRequest),
    NetworkError(String),
    FiltersChanged,
    ProtocolSortChanged {
        protocol: ProtocolFilter,
        sort: SortOrder,
    },
    ResetFilters,
    ToggleSeason,
    Retry,
    CancelSearch,
    RestoreResults,
    MoveCursor(CursorMove),
    ToggleGroup,
    TogglePick,
    SelectAll,
    ClearPicks,
    Grab,
    GrabLog,
    ToggleDetails,
    CopyLink,
    OpenInfo,
    RescanLibrary,
    BumpShow(isize),
    Help,
    HistorySearch(String),
    UpNext,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorMove {
    Relative(isize),
    First,
    Last,
    /// Half a page: relative, but it first shows the row the cursor
    /// leaves, even where it cannot move.
    HalfPage(isize),
    /// A page: relative, and the view scrolls as far first.
    Page(isize),
}

/// Facts about the running app needed to decide which bindings are active.
/// Link flags are set only after link vetting by the app; no raw links enter here.
pub struct Context<'a> {
    pub request: &'a SearchRequest,
    pub real_rows: bool,
    pub has_marks: bool,
    pub releases: bool,
    pub packs_and_episodes: bool,
    pub foreign_rows: bool,
    pub suspect_rows: bool,
    pub details_open: bool,
    pub can_copy: bool,
    pub can_open: bool,
    pub remote_session: bool,
    pub searching: bool,
    pub can_restore: bool,
    pub retry_failed: bool,
    pub grab_running: bool,
    pub has_grab_log: bool,
    pub return_to_up_next: bool,
    pub up_next_available: bool,
    /// None for standalone/skeleton rows or no cursor.
    pub group_expanded: Option<bool>,
}

impl<'a> Context<'a> {
    #[cfg(test)]
    pub fn new(request: &'a SearchRequest) -> Self {
        Self {
            request,
            real_rows: false,
            has_marks: false,
            releases: false,
            packs_and_episodes: false,
            foreign_rows: false,
            suspect_rows: false,
            details_open: false,
            can_copy: false,
            can_open: false,
            remote_session: false,
            searching: false,
            can_restore: false,
            retry_failed: false,
            grab_running: false,
            has_grab_log: false,
            return_to_up_next: false,
            up_next_available: false,
            group_expanded: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Viewport {
    pub table: bool,
    /// Data rows, excluding the results column header.
    pub table_rows: usize,
    /// Visible option rows, excluding the dropdown border.
    pub dropdown_rows: usize,
    pub details_rows: usize,
    pub details_max_scroll: usize,
    pub status_rows: usize,
    pub status_max_scroll: usize,
}

pub struct Controls {
    focus: Focus,
    /// The user chose the field that has focus: their last key or paste
    /// left focus there (an edit, a recall, a move to it, or a key it
    /// ignored), and the app has not moved focus since. Set only in
    /// [`Controls::dispatch`]; see [`Controls::land`].
    chosen: bool,
    viewport: Viewport,
    filter_bar: bool,
    query: Edit,
    categories: Edit,
    min_seeders: Edit,
    max_size: Edit,
    title: Edit,
    seed_error: Option<String>,
    size_error: Option<String>,
    /// Indexer names remain raw for matching/sending; only labels are rendered.
    indexer: String,
    indexer_names: Vec<String>,
    browse_draft: bool,
    dropdown: Option<DropdownState>,
    details_offset: usize,
    status_offset: usize,
    clipboard: String,
}

impl Controls {
    pub fn new(request: &SearchRequest, filters: &TuiFilters) -> Self {
        let indexer = request.indexer.clone().unwrap_or_default();
        let mut query = Edit::new(&request.query);
        query.select_all();
        Self {
            focus: Focus::Query,
            chosen: false,
            viewport: Viewport::default(),
            filter_bar: false,
            query,
            categories: Edit::new(&category_text(request)),
            min_seeders: Edit::new(&filters.effective.min_seeders.to_string()),
            max_size: Edit::new(&lossless_size(filters.effective.max_size_bytes.as_ref())),
            title: Edit::new(&filters.effective.title_contains),
            seed_error: None,
            size_error: None,
            indexer,
            indexer_names: request.indexer.iter().cloned().collect(),
            browse_draft: false,
            dropdown: None,
            details_offset: 0,
            status_offset: 0,
            clipboard: String::new(),
        }
    }

    pub fn focus(&self) -> Focus {
        self.focus
    }

    pub fn query(&self) -> Input<'_> {
        self.query.view("Search indexers — Enter runs it", false)
    }

    pub(super) fn categories_submit_browses(&self) -> bool {
        self.browse_draft || self.query.value().split_whitespace().next().is_none()
    }

    pub fn control_fields(
        &self,
        filters: &TuiFilters,
        request: &SearchRequest,
    ) -> LayoutControls<'_> {
        let category_placeholder = if self.categories_submit_browses() {
            "pick category (↓)"
        } else {
            "all (↓ pick)"
        };
        let fields = ControlId::ALL.map(|id| match id {
            ControlId::Categories => {
                Control::Input(self.categories.view(category_placeholder, false))
            }
            ControlId::MinSeeders => {
                Control::Input(self.min_seeders.view("", self.seed_error.is_some()))
            }
            ControlId::MaxSize => {
                Control::Input(self.max_size.view("none", self.size_error.is_some()))
            }
            ControlId::TitleContains => Control::Input(self.title.view("contains", false)),
            ControlId::HideLibrary => Control::Checkbox {
                checked: filters.hide_in_library,
                label: "hide owned",
            },
            ControlId::EnglishOnly => Control::Checkbox {
                checked: filters.effective.english_only,
                label: "English",
            },
            ControlId::HideSuspect => Control::Checkbox {
                checked: filters.effective.hide_suspect,
                label: "hide suspect",
            },
            _ => Control::Select(self.select_label(id, filters).into()),
        });
        LayoutControls {
            fields,
            network_hint: self.network_dirty(request),
        }
    }

    pub fn dropdown(&self) -> Option<Dropdown<'_>> {
        let menu = self.dropdown.as_ref()?;
        Some(Dropdown {
            control: menu.id,
            options: &menu.labels,
            selected: menu.selected,
            offset: menu.offset,
        })
    }

    /// Field cut/yank storage shared with the history picker, never the OS clipboard.
    pub fn clipboard_mut(&mut self) -> &mut String {
        &mut self.clipboard
    }

    pub fn filter_bar_open(&self) -> bool {
        self.filter_bar
    }

    pub fn browse_draft(&self) -> bool {
        self.browse_draft
    }

    pub fn numeric_error(&self) -> Option<&str> {
        self.seed_error.as_deref().or(self.size_error.as_deref())
    }

    pub fn network_dirty(&self, request: &SearchRequest) -> bool {
        let indexer = python_strip(&self.indexer);
        let applied = request.indexer.as_deref().unwrap_or_default();
        casefold(indexer) != casefold(applied)
            || !parse_categories(self.categories.value())
                .is_ok_and(|parsed| parsed == request.categories)
    }

    /// A new or repeated request starts using that mode's local filters.
    /// Retry preserves the existing network drafts; search submission has
    /// already updated its own fields after validation.
    pub fn enter_request(&mut self, request: &SearchRequest, filters: &mut ModeFilters) {
        self.browse_draft = false;
        let changed_mode = filters.switch(request.browse);
        filters.live_mut().derive_automatic(request);
        if changed_mode {
            self.sync_local_fields(filters.live());
        }
    }

    /// Restore the three network fields for a restored/cached request, not
    /// for an ordinary retry or the cancellation of a first search.
    pub fn sync_request(
        &mut self,
        request: &SearchRequest,
        filters: &mut ModeFilters,
        history: &mut QueryHistory,
    ) {
        self.enter_request(request, filters);
        self.dropdown = None;
        self.query.set(&request.query);
        if self.focus == Focus::Query {
            self.query.select_all();
        }
        self.categories.set(&category_text(request));
        self.indexer = self.indexer_value(request.indexer.as_deref().unwrap_or_default());
        history.reset_cursor();
    }

    /// Focus the body without disturbing drafts or opening/closing the bar.
    pub fn focus_results(&mut self, table: bool) {
        self.viewport.table = table;
        self.focus = self.result_focus();
        self.chosen = false;
        self.dropdown = None;
    }

    /// Something the user did not just ask for arrived (a search landed or
    /// failed, the startup probe failed): focus the body as
    /// [`Controls::focus_results`] does, unless the user is in a field
    /// they chose since focus was last moved for them. Their typing
    /// stays text there and never becomes a table action.
    pub fn land(&mut self, table: bool) {
        let field = matches!(self.focus, Focus::Query | Focus::Control(_));
        if self.chosen && field {
            self.viewport.table = table;
        } else {
            self.focus_results(table);
        }
    }

    pub fn update_viewport(&mut self, viewport: Viewport) {
        self.viewport = viewport;
        if let Some(menu) = &mut self.dropdown {
            menu.reveal(viewport.dropdown_rows);
        }
        self.details_offset = self.details_offset.min(viewport.details_max_scroll);
        self.status_offset = self.status_offset.min(viewport.status_max_scroll);
        if matches!(self.focus, Focus::Results | Focus::Pane)
            || self.focus == Focus::Details && viewport.details_max_scroll == 0
            || self.focus == Focus::Status && viewport.status_max_scroll == 0
        {
            self.focus = self.result_focus();
        }
    }

    pub fn details_offset(&self) -> usize {
        self.details_offset
    }
    pub fn status_offset(&self) -> usize {
        self.status_offset
    }
    pub fn reset_details_scroll(&mut self) {
        self.details_offset = 0;
    }
    pub fn reset_status_scroll(&mut self) {
        self.status_offset = 0;
    }

    pub fn hints(&self, context: &Context<'_>, filters: &ModeFilters) -> Vec<Hint<'static>> {
        self.bindings()
            .filter_map(|binding| self.active(binding, context, filters)?.1)
            .collect()
    }

    pub fn dispatch(
        &mut self,
        event: Event,
        context: &Context<'_>,
        filters: &mut ModeFilters,
        history: &mut QueryHistory,
    ) -> Action {
        let user = matches!(event, Event::Key(_) | Event::Paste(_));
        let action = self.dispatch_event(event, context, filters, history);
        // Intent is taken here, once, for whatever the event did: an edit,
        // a recall, a move to a field, or a key the field ignored.
        if user {
            self.chosen = matches!(self.focus, Focus::Query | Focus::Control(_));
        }
        action
    }

    fn dispatch_event(
        &mut self,
        event: Event,
        context: &Context<'_>,
        filters: &mut ModeFilters,
        history: &mut QueryHistory,
    ) -> Action {
        match event {
            // Paste is an edit, not a series of keys. Outside an editor it
            // never acts (including on a results row or open dropdown).
            Event::Paste(text) => self.edit(filters, history, |field, _| field.paste(&text)),
            Event::Key(key) => {
                let Some((code, mods)) = bindings::logical_key(&key) else {
                    return Action::Noop;
                };
                let command = self
                    .bindings()
                    .find(|b| b.code == code && b.mods == mods)
                    .and_then(|b| self.active(b, context, filters))
                    .map(|(command, _)| command);
                if let Some(command) = command {
                    return self.run(command, context, filters, history);
                }
                if let Some(dropdown) = &mut self.dropdown {
                    if let KeyCode::Char(c) = code
                        && mods.is_empty()
                        && crate::formatting::printable(c)
                    {
                        dropdown.type_search(c, self.viewport.dropdown_rows);
                    }
                    return Action::Noop;
                }
                // Input scope has no printable command bindings at all.
                self.edit(filters, history, |field, clipboard| {
                    field.key(code, mods, clipboard)
                })
            }
            _ => Action::Noop,
        }
    }

    pub fn submit_history(
        &mut self,
        query: &str,
        filters: &TuiFilters,
        history: &mut QueryHistory,
    ) -> Action {
        self.query.set(query);
        history.reset_cursor();
        self.submit(true, filters)
    }

    fn result_focus(&self) -> Focus {
        if self.viewport.table {
            Focus::Results
        } else {
            Focus::Pane
        }
    }

    fn set_focus(&mut self, focus: Focus, history: &mut QueryHistory) {
        if self.focus == focus {
            return;
        }
        self.focus = focus;
        self.dropdown = None;
        match focus {
            Focus::Query => {
                self.query.select_all();
                history.reset_cursor();
            }
            Focus::Control(ControlId::Categories) => self.categories.select_all(),
            Focus::Control(ControlId::MinSeeders) => self.min_seeders.select_all(),
            Focus::Control(ControlId::MaxSize) => self.max_size.select_all(),
            Focus::Control(ControlId::TitleContains) => self.title.select_all(),
            _ => {}
        }
    }

    fn tab(&mut self, forward: bool, history: &mut QueryHistory) {
        // BackTab from the popup returns to its own Select; Tab goes to
        // the next control in the ordinary traversal order.
        if !forward && self.dropdown.take().is_some() {
            return;
        }
        let mut stops = Vec::with_capacity(16);
        stops.push(Focus::Query);
        if self.filter_bar {
            stops.extend(ControlId::ALL.into_iter().map(Focus::Control));
        }
        stops.push(self.result_focus());
        if self.viewport.details_max_scroll != 0 {
            stops.push(Focus::Details);
        }
        if self.viewport.status_max_scroll != 0 {
            stops.push(Focus::Status);
        }
        let current = stops
            .iter()
            .position(|focus| *focus == self.focus)
            .unwrap_or(0);
        let step = if forward { 1 } else { stops.len() - 1 };
        self.set_focus(stops[(current + step) % stops.len()], history);
    }

    fn open_filters(&mut self, id: ControlId, history: &mut QueryHistory) {
        self.filter_bar = true;
        self.set_focus(Focus::Control(id), history);
    }

    fn close_filters(&mut self, filters: &TuiFilters) {
        self.filter_bar = false;
        self.browse_draft = false;
        if self.seed_error.take().is_some() {
            self.min_seeders
                .set(&filters.effective.min_seeders.to_string());
        }
        if self.size_error.take().is_some() {
            self.max_size
                .set(&lossless_size(filters.effective.max_size_bytes.as_ref()));
        }
        self.focus_results(self.viewport.table);
    }

    fn sync_local_fields(&mut self, filters: &TuiFilters) {
        self.min_seeders
            .set(&filters.effective.min_seeders.to_string());
        self.max_size
            .set(&lossless_size(filters.effective.max_size_bytes.as_ref()));
        self.title.set(&filters.effective.title_contains);
        self.seed_error = None;
        self.size_error = None;
    }

    fn submit(&mut self, from_query: bool, filters: &TuiFilters) -> Action {
        let query = self
            .query
            .value()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let categories_text = python_strip(self.categories.value());
        if from_query && query.is_empty() && categories_text.is_empty() {
            return Action::NetworkError(
                "query must not be empty — or b to browse a category".into(),
            );
        }
        let categories = match parse_categories(categories_text) {
            Ok(categories) => categories,
            Err(error) => return Action::NetworkError(format!("categories: {error}")),
        };
        let browse = query.is_empty() || (!from_query && self.browse_draft);
        if browse && categories.is_none() {
            return Action::NetworkError(
                "browse requires categories, for example movies or tv".into(),
            );
        }
        if browse {
            self.query.set("");
        }
        self.close_filters(filters);
        let indexer = python_strip(&self.indexer);
        Action::Search(SearchRequest {
            query: if browse { String::new() } else { query },
            browse,
            indexer: (!indexer.is_empty()).then(|| indexer.to_owned()),
            categories,
            episode_target: None,
        })
    }

    fn edit(
        &mut self,
        filters: &mut ModeFilters,
        history: &mut QueryHistory,
        edit: impl FnOnce(&mut Edit, &mut String) -> bool,
    ) -> Action {
        let control = match self.focus {
            Focus::Query => {
                if edit(&mut self.query, &mut self.clipboard) {
                    history.reset_cursor();
                }
                return Action::Noop;
            }
            Focus::Control(id) => id,
            _ => return Action::Noop,
        };
        let field = match control {
            ControlId::Categories => &mut self.categories,
            ControlId::MinSeeders => &mut self.min_seeders,
            ControlId::MaxSize => &mut self.max_size,
            ControlId::TitleContains => &mut self.title,
            _ => return Action::Noop,
        };
        if !edit(field, &mut self.clipboard) {
            return Action::Noop;
        }
        let live = filters.live_mut();
        match control {
            ControlId::MinSeeders => match parse_min_seeders_text(field.value()) {
                Ok(value) => {
                    self.seed_error = None;
                    if live.effective.min_seeders == value {
                        return Action::Noop;
                    }
                    live.effective.min_seeders = value;
                }
                Err(error) => {
                    self.seed_error = Some(format!("min seeders: {error}"));
                    return Action::Noop;
                }
            },
            ControlId::MaxSize => match parse_size_text(field.value()) {
                Ok(value) => {
                    self.size_error = None;
                    if live.effective.max_size_bytes == value {
                        return Action::Noop;
                    }
                    live.effective.max_size_bytes = value;
                }
                Err(error) => {
                    self.size_error = Some(format!("max size: {error}"));
                    return Action::Noop;
                }
            },
            ControlId::TitleContains => live.effective.title_contains = field.value().to_owned(),
            _ => return Action::Noop,
        }
        Action::FiltersChanged
    }

    fn run(
        &mut self,
        command: Command,
        context: &Context<'_>,
        filters: &mut ModeFilters,
        history: &mut QueryHistory,
    ) -> Action {
        use Command::*;
        match command {
            Escape => Action::Noop, // The active binding resolves this to a specific Back step.
            Effect(action) => action.into_action(),
            Back(step) => match step {
                bindings::Back::Dropdown => {
                    self.dropdown = None;
                    Action::Noop
                }
                bindings::Back::Filters => {
                    self.close_filters(filters.live());
                    Action::Noop
                }
                bindings::Back::Query | bindings::Back::Region => {
                    self.focus_results(self.viewport.table);
                    Action::Noop
                }
                bindings::Back::CancelSearch => Action::CancelSearch,
                bindings::Back::RestoreResults => Action::RestoreResults,
                bindings::Back::Details => Action::ToggleDetails,
                bindings::Back::UpNext => Action::UpNext,
            },
            Move(move_by) => Action::MoveCursor(move_by),
            Page(direction) => Action::MoveCursor(CursorMove::HalfPage(
                direction * (self.viewport.table_rows / 2).max(1) as isize,
            )),
            FullPage(direction) => Action::MoveCursor(CursorMove::Page(
                direction * self.viewport.table_rows.clamp(1, isize::MAX as usize) as isize,
            )),
            Scroll(movement) => {
                let (offset, rows, max) = if self.focus == Focus::Details {
                    (
                        &mut self.details_offset,
                        self.viewport.details_rows,
                        self.viewport.details_max_scroll,
                    )
                } else {
                    (
                        &mut self.status_offset,
                        self.viewport.status_rows,
                        self.viewport.status_max_scroll,
                    )
                };
                *offset = movement.apply(*offset, rows, max);
                Action::Noop
            }
            Tab(forward) => {
                self.tab(forward, history);
                Action::Noop
            }
            FocusQuery => {
                self.set_focus(Focus::Query, history);
                Action::Noop
            }
            HistorySearch => {
                if !history.entries().is_empty() {
                    self.dropdown = None;
                }
                Action::HistorySearch(if self.focus == Focus::Query {
                    self.query.value().to_owned()
                } else {
                    String::new()
                })
            }
            Recall(older) => {
                if let Some(recalled) = history.recall(older, self.query.value()) {
                    self.query.set(recalled);
                }
                Action::Noop
            }
            Submit => self.submit(self.focus == Focus::Query, filters.live()),
            OpenDropdown => {
                if let Focus::Control(id) = self.focus {
                    self.open_dropdown(id, filters.live());
                }
                Action::Noop
            }
            PickDropdown => self.pick_dropdown(filters, context.request),
            ToggleCheckbox => {
                if let Focus::Control(id) = self.focus {
                    self.toggle_checkbox(id, filters, context.request)
                } else {
                    Action::Noop
                }
            }
            Highlight(movement) => {
                if let Some(dropdown) = &mut self.dropdown {
                    dropdown.highlight(movement, self.viewport.dropdown_rows);
                }
                Action::Noop
            }
            FilterBar => {
                if self.filter_bar {
                    self.close_filters(filters.live());
                } else {
                    self.open_filters(ControlId::Categories, history);
                }
                Action::Noop
            }
            FocusTitle => {
                self.open_filters(ControlId::TitleContains, history);
                Action::Noop
            }
            Browse => {
                self.browse_draft = true;
                self.open_filters(ControlId::Categories, history);
                Action::Noop
            }
            Local(change) => self.apply_local(change, filters, context.request),
            BumpShow(direction) => Action::BumpShow(direction * SHOW_BUMP),
        }
    }
}

fn parse_categories(text: &str) -> Result<Option<Vec<Magnitude>>, String> {
    match python_strip(text) {
        "" => Ok(None),
        text => category_ids_with(text, InvalidToken::Redact).map(Some),
    }
}

fn category_text(request: &SearchRequest) -> String {
    request
        .categories
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}
