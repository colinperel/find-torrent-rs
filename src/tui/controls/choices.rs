//! Select options and application of local filter shortcuts and choices.
use super::{Action, Controls, bindings::RegionMove};
use crate::{
    formatting::terminal_text,
    models::{
        IndexerRef, NAMED_CATEGORIES, ProtocolFilter, RESOLUTIONS, SortOrder, categories_label,
        category_ids,
    },
    python::python_strip,
    titles::{KindFilter, casefold},
    tui::{
        layout::ControlId,
        state::{
            ModeFilters, PROTOCOL_CYCLE, SORT_CYCLE, SearchRequest, TableSort, TuiFilters,
            cycle_next,
        },
    },
};
use std::{
    collections::{BTreeSet, HashSet},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Local {
    Protocol,
    Sort,
    HideLibrary,
    HideSuspect,
    English,
    Kind,
    Resolution,
    Season,
    Reset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Category(String),
    Indexer(String),
    Protocol(ProtocolFilter),
    Sort(TableSort),
    HideLibrary(bool),
    English(bool),
    Kind(KindFilter),
    Resolution(BTreeSet<String>),
    HideSuspect(bool),
}

const KINDS: [KindFilter; 3] = [KindFilter::All, KindFilter::Packs, KindFilter::Episodes];

pub(in crate::tui) fn resolution_label(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        return "all".into();
    }
    let ordered: Vec<_> = RESOLUTIONS
        .into_iter()
        .filter(|value| set.contains(*value))
        .collect();
    ordered.join(",")
}

impl Choice {
    fn label(&self) -> String {
        match self {
            Self::Category(alias) if alias.is_empty() => "All categories".into(),
            Self::Category(alias) => NAMED_CATEGORIES
                .iter()
                .find(|category| category.alias == alias)
                .map_or_else(
                    || {
                        category_ids(alias)
                            .ok()
                            .filter(|ids| !ids.is_empty())
                            .map_or_else(|| terminal_text(alias), |ids| categories_label(&ids))
                    },
                    |category| format!("{} ({})", category.label, category.id),
                ),
            Self::Indexer(name) if name.is_empty() => "all indexers".into(),
            Self::Indexer(name) => terminal_text(name),
            Self::Protocol(value) => value.to_string(),
            Self::Sort(TableSort::Ranked(value)) => value.to_string(),
            Self::Sort(TableSort::Season) => "season".into(),
            Self::Kind(value) => value.to_string(),
            Self::Resolution(value) => resolution_label(value),
            Self::HideLibrary(_) | Self::English(_) | Self::HideSuspect(_) => String::new(),
        }
    }
}

pub(super) struct DropdownState {
    pub id: ControlId,
    choices: Vec<Choice>,
    pub labels: Vec<String>,
    pub selected: usize,
    pub offset: usize,
    search: String,
    typed_at: Option<Instant>,
}

impl DropdownState {
    const TYPE_TIMEOUT: Duration = Duration::from_millis(700);

    fn new(id: ControlId, choices: Vec<Choice>, active: &Choice) -> Self {
        let selected = choices
            .iter()
            .position(|choice| choice == active)
            .unwrap_or(0);
        let labels = choices.iter().map(Choice::label).collect();
        Self {
            id,
            choices,
            labels,
            selected,
            offset: 0,
            search: String::new(),
            typed_at: None,
        }
    }

    pub fn reveal(&mut self, rows: usize) {
        if rows > 0 {
            self.offset = self
                .offset
                .min(self.selected)
                .min(self.choices.len().saturating_sub(rows))
                .max((self.selected + 1).saturating_sub(rows));
        }
    }

    pub fn type_search(&mut self, c: char, rows: usize) {
        let now = Instant::now();
        if self
            .typed_at
            .is_some_and(|typed| now.duration_since(typed) >= Self::TYPE_TIMEOUT)
        {
            self.search.clear();
        }
        self.typed_at = Some(now);
        self.search.push(c);
        let needle = self.search.to_lowercase();
        self.selected = self
            .labels
            .iter()
            .enumerate()
            .filter_map(|(i, label)| {
                let lower = label.to_lowercase();
                lower
                    .find(&needle)
                    .map(|at| (lower[..at].chars().count(), i))
            })
            .min()
            .map_or(self.selected, |(_, i)| i);
        self.reveal(rows);
    }

    pub fn highlight(&mut self, step: RegionMove, rows: usize) {
        let count = self.choices.len();
        if count == 0 {
            return;
        }
        self.selected = match step {
            // Textual wraps the adjacent enabled choice at the ends.
            RegionMove::Line(-1) if self.selected == 0 => count - 1,
            RegionMove::Line(1) if self.selected + 1 == count => 0,
            _ => step.apply(self.selected, rows, count - 1),
        };
        self.reveal(rows);
        // OptionList's navigation keys restart the typing timeout as well.
        if self
            .typed_at
            .is_some_and(|t| t.elapsed() < Self::TYPE_TIMEOUT)
        {
            self.typed_at = Some(Instant::now());
        }
    }
}

impl Controls {
    pub fn show_indexers(&mut self, indexers: &[IndexerRef], request: &SearchRequest) {
        let mut seen = HashSet::new();
        self.indexer_names = indexers
            .iter()
            .filter(|indexer| indexer.enabled)
            .filter(|indexer| !indexer.name.is_empty() && seen.insert(casefold(&indexer.name)))
            .map(|indexer| indexer.name.clone())
            .collect();
        self.indexer_value(request.indexer.as_deref().unwrap_or_default());
        self.indexer = self.indexer_value(&self.indexer.clone());
        if let Some(previous) = self
            .dropdown
            .as_ref()
            .filter(|d| d.id == ControlId::Indexer)
        {
            let highlighted = match previous.choices.get(previous.selected) {
                Some(Choice::Indexer(name)) => casefold(name),
                _ => casefold(&self.indexer),
            };
            let mut updated = self.indexer_dropdown();
            if let Some(index) = updated.choices.iter().position(|choice| match choice {
                Choice::Indexer(name) => casefold(name) == highlighted,
                _ => false,
            }) {
                updated.selected = index;
                updated.offset = previous.offset;
            }
            updated.reveal(self.viewport.dropdown_rows);
            self.dropdown = Some(updated);
        }
    }

    pub(super) fn indexer_value(&mut self, value: &str) -> String {
        if value.is_empty() {
            return String::new();
        }
        let key = casefold(value);
        if let Some(existing) = self.indexer_names.iter().find(|name| casefold(name) == key) {
            return existing.clone();
        }
        self.indexer_names.push(value.to_owned());
        value.to_owned()
    }

    fn category_dropdown(&self) -> DropdownState {
        let browse = self.categories_submit_browses();
        let mut choices: Vec<Choice> = Vec::new();
        if !browse {
            choices.push(Choice::Category(String::new()));
        }
        choices.extend(
            NAMED_CATEGORIES
                .iter()
                .map(|category| Choice::Category(category.alias.to_owned())),
        );
        let raw = python_strip(self.categories.value());
        let active = if raw.is_empty() {
            if browse {
                choices[0].clone()
            } else {
                Choice::Category(String::new())
            }
        } else if let Ok(ids) = category_ids(raw)
            && !ids.is_empty()
        {
            if let Some(known) = (ids.len() == 1)
                .then(|| {
                    NAMED_CATEGORIES
                        .iter()
                        .find(|category| ids[0] == category.id.into())
                })
                .flatten()
            {
                Choice::Category(known.alias.to_owned())
            } else {
                let custom = Choice::Category(raw.to_owned());
                if !choices.contains(&custom) {
                    choices.push(custom.clone());
                }
                custom
            }
        } else {
            // Invalid/partial draft: never offer an unsubmittable choice.
            // Highlight a matching named category (or the first named choice)
            // without altering the text field until the user confirms.
            let needle = casefold(raw);
            let matched = NAMED_CATEGORIES
                .iter()
                .find(|category| {
                    category.alias.starts_with(&needle)
                        || casefold(category.label).starts_with(&needle)
                })
                .unwrap_or(&NAMED_CATEGORIES[0]);
            Choice::Category(matched.alias.to_owned())
        };
        DropdownState::new(ControlId::Categories, choices, &active)
    }

    fn indexer_dropdown(&self) -> DropdownState {
        let choices = std::iter::once(String::new())
            .chain(self.indexer_names.iter().cloned())
            .map(Choice::Indexer)
            .collect();
        DropdownState::new(
            ControlId::Indexer,
            choices,
            &Choice::Indexer(self.indexer.clone()),
        )
    }

    fn selected_choice(&self, id: ControlId, filters: &TuiFilters) -> Option<Choice> {
        Some(match id {
            ControlId::Indexer => Choice::Indexer(self.indexer.clone()),
            ControlId::Protocol => Choice::Protocol(filters.effective.protocol_filter),
            ControlId::Sort => Choice::Sort(filters.table_sort()),
            ControlId::Kind => Choice::Kind(filters.effective.kind),
            ControlId::Resolution => Choice::Resolution(filters.effective.resolution.clone()),
            _ => return None,
        })
    }

    pub(super) fn select_label(&self, id: ControlId, filters: &TuiFilters) -> String {
        self.selected_choice(id, filters)
            .map_or_else(String::new, |choice| choice.label())
    }

    pub(super) fn open_dropdown(&mut self, id: ControlId, filters: &TuiFilters) {
        if id == ControlId::Categories {
            self.dropdown = Some(self.category_dropdown());
            return;
        }
        if id == ControlId::Indexer {
            self.dropdown = Some(self.indexer_dropdown());
            return;
        }
        let Some(active) = self.selected_choice(id, filters) else {
            return;
        };
        let options = match id {
            ControlId::Protocol => ProtocolFilter::ALL
                .iter()
                .copied()
                .map(Choice::Protocol)
                .collect(),
            ControlId::Sort => SortOrder::ALL
                .iter()
                .copied()
                .map(TableSort::Ranked)
                .chain([TableSort::Season])
                .map(Choice::Sort)
                .collect(),
            ControlId::Kind => KINDS.into_iter().map(Choice::Kind).collect(),
            ControlId::Resolution => {
                let mut options: Vec<_> = std::iter::once(BTreeSet::new())
                    .chain(RESOLUTIONS.map(|r| BTreeSet::from([r.to_owned()])))
                    .map(Choice::Resolution)
                    .collect();
                if !options.contains(&active) {
                    options.push(active.clone());
                }
                options
            }
            _ => return,
        };
        self.dropdown = Some(DropdownState::new(id, options, &active));
    }

    pub(super) fn toggle_checkbox(
        &mut self,
        id: ControlId,
        filters: &mut ModeFilters,
        request: &SearchRequest,
    ) -> Action {
        let local = match id {
            ControlId::HideLibrary => Local::HideLibrary,
            ControlId::EnglishOnly => Local::English,
            ControlId::HideSuspect => Local::HideSuspect,
            _ => return Action::Noop,
        };
        self.apply_local(local, filters, request)
    }

    pub(super) fn pick_dropdown(
        &mut self,
        filters: &mut ModeFilters,
        request: &SearchRequest,
    ) -> Action {
        let Some(menu) = self.dropdown.take() else {
            return Action::Noop;
        };
        let Some(pick) = menu.choices.into_iter().nth(menu.selected) else {
            return Action::Noop;
        };
        // Accepting an automatic value pins it, even if the label is unchanged.
        let live = filters.live();
        let automatic = match pick {
            Choice::Sort(_) => !live.sort_explicit,
            Choice::Kind(_) => !live.kind_explicit,
            _ => false,
        };
        if !automatic && self.selected_choice(menu.id, live).as_ref() == Some(&pick) {
            return Action::Noop;
        }
        self.apply_choice(pick, filters.live_mut(), request)
    }

    pub(super) fn apply_local(
        &mut self,
        local: Local,
        filters: &mut ModeFilters,
        request: &SearchRequest,
    ) -> Action {
        let live = filters.live();
        let choice = match local {
            Local::Protocol => {
                Choice::Protocol(cycle_next(live.effective.protocol_filter, &PROTOCOL_CYCLE))
            }
            Local::Sort => Choice::Sort(cycle_next(live.table_sort(), &SORT_CYCLE)),
            Local::HideLibrary => Choice::HideLibrary(!live.hide_in_library),
            Local::HideSuspect => Choice::HideSuspect(!live.effective.hide_suspect),
            Local::English => Choice::English(!live.effective.english_only),
            Local::Kind => Choice::Kind(cycle_next(live.effective.kind, &KINDS)),
            Local::Resolution => {
                let next = if live.effective.resolution.len() == 1 {
                    RESOLUTIONS
                        .iter()
                        .position(|r| live.effective.resolution.contains(*r))
                        .map_or(0, |i| i + 1)
                } else {
                    0
                };
                Choice::Resolution(
                    RESOLUTIONS
                        .get(next)
                        .map(|r| (*r).to_owned())
                        .into_iter()
                        .collect(),
                )
            }
            Local::Season => {
                filters.live_mut().season_only = !live.season_only;
                filters.live_mut().derive_automatic(request);
                return Action::ToggleSeason;
            }
            Local::Reset => {
                filters.reset();
                filters.live_mut().derive_automatic(request);
                self.sync_local_fields(filters.live());
                return Action::ResetFilters;
            }
        };
        self.apply_choice(choice, filters.live_mut(), request)
    }

    fn apply_choice(
        &mut self,
        choice: Choice,
        filters: &mut TuiFilters,
        request: &SearchRequest,
    ) -> Action {
        match choice {
            Choice::Category(alias) => {
                self.categories.set(&alias);
                return Action::Noop;
            }
            Choice::Indexer(value) => {
                self.indexer = value;
                return Action::Noop;
            }
            Choice::Protocol(value) => {
                let old_sort = filters.effective.sort_order;
                filters.effective.protocol_filter = value;
                filters.derive_automatic(request);
                if filters.effective.sort_order != old_sort {
                    return Action::ProtocolSortChanged {
                        protocol: value,
                        sort: filters.effective.sort_order,
                    };
                }
            }
            Choice::Sort(value) => filters.choose_sort(value, request.browse),
            Choice::HideLibrary(value) => filters.hide_in_library = value,
            Choice::English(value) => filters.effective.english_only = value,
            Choice::Kind(value) => {
                filters.effective.kind = value;
                filters.kind_explicit = true;
            }
            Choice::Resolution(value) => filters.effective.resolution = value,
            Choice::HideSuspect(value) => filters.effective.hide_suspect = value,
        }
        Action::FiltersChanged
    }
}
