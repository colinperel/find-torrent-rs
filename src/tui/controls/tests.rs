use super::*;
use crate::{
    models::{IndexerRef, ProtocolFilter, SortOrder},
    titles::KindFilter,
    tui::footer,
};
use crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};

struct Main {
    controls: Controls,
    filters: ModeFilters,
    history: QueryHistory,
    request: SearchRequest,
}

impl Main {
    fn new(query: &str) -> Self {
        let request = SearchRequest {
            query: query.into(),
            browse: false,
            indexer: None,
            categories: None,
            episode_target: None,
        };
        let launch = TuiFilters::new(
            ProtocolFilter::Torrent,
            SortOrder::Quality,
            5.into(),
            Some((2 << 30).into()),
        );
        let mut controls = Controls::new(&request, &launch);
        let mut filters = ModeFilters::new(launch, false);
        controls.enter_request(&request, &mut filters);
        Self {
            controls,
            filters,
            history: QueryHistory::default(),
            request,
        }
    }

    fn event(&mut self, event: Event, state: impl FnOnce(&mut Context<'_>)) -> Action {
        let mut cx = Context::new(&self.request);
        state(&mut cx);
        self.controls
            .dispatch(event, &cx, &mut self.filters, &mut self.history)
    }

    fn key(&mut self, code: KeyCode) -> Action {
        self.event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)), |_| {})
    }

    fn modified(&mut self, code: KeyCode, modifiers: KeyModifiers) -> Action {
        self.event(Event::Key(KeyEvent::new(code, modifiers)), |_| {})
    }

    fn paste(&mut self, value: &str) -> Action {
        self.event(Event::Paste(value.into()), |_| {})
    }

    fn hint(
        &self,
        action: footer::Action,
        facts: impl FnOnce(&mut Context<'_>),
    ) -> Option<&'static str> {
        let mut cx = Context::new(&self.request);
        facts(&mut cx);
        self.controls
            .hints(&cx, &self.filters)
            .into_iter()
            .find(|hint| hint.action == action)
            .map(|hint| hint.label)
    }

    fn input(&self, id: ControlId) -> Input<'_> {
        match self
            .controls
            .control_fields(self.filters.live(), &self.request)
            .fields[id as usize]
        {
            Control::Input(input) => input,
            Control::Select(_) => panic!("expected editable input"),
        }
    }

    fn settle(&mut self, request: SearchRequest) {
        self.controls.enter_request(&request, &mut self.filters);
        self.request = request;
        self.controls.focus_results(true);
    }
}

use KeyCode::*;

#[test]
fn query_edits_and_paste_never_fire_printable_bindings() {
    let mut app = Main::new("old query");
    let text = "/?daq AtzD0Lfpxemvb+-=_jkgGcor";
    for c in text.chars() {
        assert_eq!(app.key(Char(c)), Action::Noop);
    }
    assert_eq!(app.controls.query().value, text);
    assert_eq!(app.key(Home), Action::Noop);
    assert_eq!(app.paste("界\nd\ny\nq"), Action::Noop);
    assert_eq!(app.controls.query().cursor, "界".len());
    assert_eq!(app.modified(Left, KeyModifiers::SHIFT), Action::Noop);
    assert_eq!(app.controls.query().selection, Some((0, "界".len())));
    assert_eq!(app.key(Char('字')), Action::Noop);
    assert_eq!(app.controls.query().value, format!("字{text}"));
    assert_eq!(app.modified(Char('c'), KeyModifiers::CONTROL), Action::Quit);
    let released = KeyEvent::new_with_kind_and_state(
        Char('q'),
        KeyModifiers::CONTROL,
        KeyEventKind::Release,
        KeyEventState::NONE,
    );
    assert_eq!(app.event(Event::Key(released), |_| {}), Action::Noop);
    assert_eq!(app.key(Esc), Action::Noop);
    assert_eq!(app.paste("q\nd\ny"), Action::Noop);
    assert_eq!(app.controls.focus(), Focus::Pane);
}

#[test]
fn field_word_delete_and_cut_respect_selection_and_the_local_clipboard() {
    let mut app = Main::new("abc界");
    app.key(Home);
    app.key(Right);
    app.modified(Right, KeyModifiers::SHIFT);
    app.modified(Char('w'), KeyModifiers::CONTROL);
    assert_eq!(app.controls.query().value, "ac界");
    app.key(End);
    app.modified(Left, KeyModifiers::SHIFT);
    app.modified(Char('x'), KeyModifiers::CONTROL);
    assert_eq!(app.controls.query().value, "ac");
    assert_eq!(app.controls.clipboard_mut(), "界");
    app.modified(Char('v'), KeyModifiers::CONTROL);
    assert_eq!(app.controls.query().value, "ac界");
}

#[test]
fn query_recall_uses_exact_draft_and_refocusing_restarts_prefix() {
    let mut app = Main::new("");
    for query in ["Straße Recut", "Other Film", "STRASSE Show"] {
        app.history.remember(query);
    }
    app.paste(" straß  ");
    app.key(Up);
    assert_eq!(app.controls.query().value, "STRASSE Show");
    app.key(Up);
    assert_eq!(app.controls.query().value, "Straße Recut");
    app.key(Down);
    app.key(Down);
    assert_eq!(app.controls.query().value, " straß  ");
    assert_eq!(
        app.modified(Char('r'), KeyModifiers::CONTROL),
        Action::HistorySearch(" straß  ".into())
    );
    app.key(Esc);
    assert_eq!(
        app.modified(Char('r'), KeyModifiers::CONTROL),
        Action::HistorySearch(String::new())
    );
    app.key(Char('/'));
    app.paste("oth");
    app.key(Up);
    assert_eq!(app.controls.query().value, "Other Film");
}

#[test]
fn indexer_drafts_use_discovery_names_and_only_apply_on_submit() {
    let mut app = Main::new("Fixture Show");
    app.request.indexer = Some("yt".into());
    app.controls
        .sync_request(&app.request, &mut app.filters, &mut app.history);
    let indexer = |i, name: &str, enabled| IndexerRef {
        indexer_id: Magnitude::from(i),
        name: name.into(),
        enabled,
    };
    app.controls.show_indexers(
        &[
            indexer(1, "\x1b[bold red] Name\x07", true),
            indexer(2, "YTS", true),
            indexer(3, "yts", true),
            indexer(4, "Disabled", false),
        ],
        &app.request,
    );
    app.controls.focus_results(true);
    app.key(Char('f'));
    app.paste("tv");
    app.key(Tab);
    assert_eq!(app.key(Down), Action::Noop);
    assert_eq!(
        app.controls.dropdown().unwrap().options,
        ["⚠ all indexers", "⚠ [bold red] Name", "⚠ YTS", "⚠ yt"]
    );
    app.paste("q\n\x1b");
    assert_eq!(app.controls.dropdown().unwrap().selected, 3);
    assert_eq!(app.key(Char('y')), Action::Noop);
    assert_eq!(app.controls.dropdown().unwrap().selected, 2);
    assert_eq!(app.key(Enter), Action::Noop);
    assert!(app.controls.network_dirty(&app.request));
    let Action::Search(request) = app.key(Enter) else {
        panic!("Enter on closed indexer should apply")
    };
    assert_eq!(request.indexer.as_deref(), Some("YTS"));
    assert_eq!(request.categories.as_deref(), Some(&[5000.into()][..]));
    assert_eq!(request.query, "Fixture Show");
    assert!(!app.controls.filter_bar_open());
}

#[test]
fn dropdown_pages_keep_highlight_visible_without_scrolling_on_every_arrow() {
    let mut app = Main::new("fixture");
    let indexers: Vec<_> = (1..=12)
        .map(|id| IndexerRef {
            indexer_id: id.into(),
            name: format!("Fixture {id}"),
            enabled: true,
        })
        .collect();
    app.controls.show_indexers(&indexers, &app.request);
    app.controls.focus_results(true);
    app.key(Char('f'));
    app.key(Tab);
    app.key(Down);
    app.controls.update_viewport(Viewport {
        table: true,
        dropdown_rows: 4,
        ..Viewport::default()
    });
    app.key(PageDown);
    let menu = app.controls.dropdown().unwrap();
    assert_eq!((menu.selected, menu.offset), (4, 1));
    app.key(PageDown);
    let menu = app.controls.dropdown().unwrap();
    assert_eq!((menu.selected, menu.offset), (8, 5));
    app.key(Up);
    let menu = app.controls.dropdown().unwrap();
    assert_eq!((menu.selected, menu.offset), (7, 5));
    app.key(PageUp);
    let menu = app.controls.dropdown().unwrap();
    assert_eq!((menu.selected, menu.offset), (3, 3));
    app.key(Esc);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::Indexer));
    assert!(!app.controls.network_dirty(&app.request));
    app.key(Down);
    app.modified(Tab, KeyModifiers::SHIFT);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::Indexer));
    app.key(Down);
    app.key(Tab);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::Protocol));
}

#[test]
fn numeric_drafts_keep_last_applied_values_and_clear_only_their_own_errors() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    app.key(Char('f'));
    for _ in 0..5 {
        app.key(Tab);
    }
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::MinSeeders));
    assert_eq!(app.paste("bad"), Action::Noop);
    assert_eq!(app.filters.live().min_seeders, 5.into());
    assert!(app.input(ControlId::MinSeeders).invalid);
    app.key(Tab);
    assert_eq!(app.paste("7notavalidunit"), Action::Noop);
    assert!(
        app.controls
            .numeric_error()
            .unwrap()
            .starts_with("min seeders:")
    );
    assert_eq!(app.filters.live().max_size_bytes, Some((2 << 30).into()));
    assert!(app.input(ControlId::MaxSize).invalid);
    assert_eq!(app.key(Enter), Action::Noop);
    app.modified(Tab, KeyModifiers::SHIFT);
    assert_eq!(app.paste("7"), Action::FiltersChanged);
    assert_eq!(app.filters.live().min_seeders, 7.into());
    let error = app.controls.numeric_error().unwrap();
    assert!(error.starts_with("max size:"));
    assert!(!error.contains("notavalidunit"));
    app.key(Esc);
    assert!(app.controls.numeric_error().is_none());
    assert_eq!(app.input(ControlId::MaxSize).value, "2G");
    assert_eq!(app.input(ControlId::MinSeeders).value, "7");
    assert!(!app.controls.filter_bar_open());
}

#[test]
fn browse_applies_only_with_categories_and_restores_mode_preferences_without_network() {
    let mut app = Main::new("Fixture S01");
    assert_eq!(app.filters.live().kind, KindFilter::Packs);
    app.controls.focus_results(true);
    assert_eq!(app.key(Char('p')), Action::FiltersChanged);
    assert_eq!(app.filters.live().protocol_filter, ProtocolFilter::Any);
    assert_eq!(app.filters.live().sort_order, SortOrder::Newest);
    assert_eq!(app.key(Char('s')), Action::FiltersChanged);
    assert_eq!(app.filters.live().sort_order, SortOrder::Largest);
    assert_eq!(app.key(Char('p')), Action::FiltersChanged);
    assert_eq!(app.filters.live().sort_order, SortOrder::Largest);
    app.key(Char('t'));
    let prior = app.request.clone();
    app.key(Char('b'));
    assert!(app.controls.browse_draft());
    assert_eq!(app.controls.query().value, prior.query);
    assert!(
        matches!(app.key(Enter), Action::NetworkError(message) if message.starts_with("browse requires categories"))
    );
    app.paste("movies,");
    assert!(app.controls.network_dirty(&app.request));
    assert!(
        matches!(app.key(Enter), Action::NetworkError(message) if message.starts_with("categories:"))
    );
    app.key(Backspace);
    let Action::Search(request) = app.key(Enter) else {
        panic!("valid browse should start")
    };
    assert!(request.browse && request.query.is_empty());
    app.settle(request);
    assert_eq!(app.filters.live().protocol_filter, ProtocolFilter::Torrent);
    assert_eq!(app.filters.live().sort_order, SortOrder::Seeders);
    assert_eq!(app.filters.live().kind, KindFilter::All);
    assert!(!app.filters.live().season_only);
    app.controls
        .sync_request(&prior, &mut app.filters, &mut app.history);
    app.request = prior;
    assert_eq!(app.filters.live().protocol_filter, ProtocolFilter::Usenet);
    assert_eq!(app.filters.live().sort_order, SortOrder::Largest);
    assert_eq!(app.filters.live().kind, KindFilter::Packs);
    assert_eq!(app.controls.query().value, "Fixture S01");
    assert!(!app.controls.network_dirty(&app.request));
    app.key(Char('f'));
    app.paste("books");
    app.key(Esc);
    assert_eq!(app.key(Char('0')), Action::ResetFilters);
    assert_eq!(app.filters.live().kind, KindFilter::Packs);
    assert!(app.filters.live().season_only);
    assert!(app.controls.network_dirty(&app.request));
    app.controls.enter_request(&app.request, &mut app.filters);
    assert!(
        app.controls.network_dirty(&app.request),
        "r retry keeps the network draft"
    );
    app.key(Char('/'));
    let Action::Search(request) = app.key(Enter) else {
        panic!("query submit must read categories draft")
    };
    assert_eq!(request.categories.as_deref(), Some(&[7000.into()][..]));
}

#[test]
fn resolution_dropdown_preserves_launch_set_and_v_cycles_single_values() {
    let mut app = Main::new("fixture");
    let mut launch = app.filters.live().clone();
    launch.resolution = ["2160p".into(), "1080p".into()].into();
    app.filters = ModeFilters::new(launch, false);
    app.controls.focus_results(true);
    app.key(Char('f'));
    for _ in 0..10 {
        app.key(Tab);
    }
    app.key(Enter);
    let menu = app.controls.dropdown().unwrap();
    assert_eq!(menu.options[menu.selected], "res: 2160p,1080p");
    assert_eq!(app.key(Enter), Action::Noop);
    app.key(Esc);
    assert_eq!(app.key(Char('v')), Action::FiltersChanged);
    assert_eq!(app.filters.live().resolution, ["2160p".into()].into());
    for _ in 0..4 {
        assert_eq!(app.key(Char('v')), Action::FiltersChanged);
    }
    assert!(app.filters.live().resolution.is_empty());
    assert_eq!(app.key(Char('0')), Action::ResetFilters);
    assert_eq!(
        app.filters.live().resolution,
        ["2160p".into(), "1080p".into()].into()
    );
}

#[test]
fn body_actions_and_footer_follow_rows_details_and_back_order() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    for key in [Char(' '), Char('d'), Char('z'), Char('c'), Enter] {
        assert_eq!(app.key(key), Action::Noop, "no effects on skeletons");
    }
    assert_eq!(app.hint(footer::Action::Grab, |_| {}), None);
    let facts = |cx: &mut Context<'_>| {
        cx.real_rows = true;
        cx.details_open = true;
        cx.can_copy = true;
        cx.group_expanded = Some(false);
    };
    assert_eq!(app.hint(footer::Action::CopyLink, facts), Some("copy link"));
    assert_eq!(
        app.event(
            Event::Key(KeyEvent::new(Char('c'), KeyModifiers::NONE)),
            facts
        ),
        Action::CopyLink
    );
    assert_eq!(app.hint(footer::Action::OpenInfo, facts), None);
    assert_eq!(app.hint(footer::Action::ToggleGroup, facts), Some("expand"));
    app.key(Char('f'));
    app.key(Tab);
    app.key(Tab);
    assert_eq!(app.key(Enter), Action::Noop);
    assert_eq!(
        app.hint(footer::Action::Back, facts),
        Some("close dropdown")
    );
    assert_eq!(app.hint(footer::Action::FocusQuery, facts), None);
    app.key(Down);
    assert_eq!(app.key(Enter), Action::FiltersChanged);
    assert_eq!(app.filters.live().protocol_filter, ProtocolFilter::Usenet);
    assert_eq!(app.hint(footer::Action::Back, facts), Some("close filters"));
    app.controls.focus_results(true);
    let searching = |cx: &mut Context<'_>| {
        facts(cx);
        cx.searching = true;
        cx.can_restore = true;
    };
    assert_eq!(
        app.hint(footer::Action::Back, searching),
        Some("cancel search")
    );
    let esc = || Event::Key(KeyEvent::new(Esc, KeyModifiers::NONE));
    assert_eq!(app.event(esc(), searching), Action::CancelSearch);
    let failed = |cx: &mut Context<'_>| {
        facts(cx);
        cx.can_restore = true;
    };
    assert_eq!(
        app.hint(footer::Action::Back, failed),
        Some("restore results")
    );
    assert_eq!(app.event(esc(), failed), Action::RestoreResults);
    app.event(esc(), facts);
    assert!(!app.controls.filter_bar_open());
    assert_eq!(app.hint(footer::Action::Back, facts), Some("close details"));
    assert_eq!(app.event(esc(), facts), Action::ToggleDetails);
    assert_eq!(app.hint(footer::Action::Back, |_| {}), None);
    assert_eq!(
        app.key(Esc),
        Action::Noop,
        "bottom Esc never clears picks or quits"
    );
}

#[test]
fn overflow_focus_is_a_tab_stop_only_while_it_can_scroll() {
    let mut app = Main::new("fixture");
    let viewport = Viewport {
        table: true,
        table_rows: 9,
        dropdown_rows: 0,
        details_rows: 6,
        details_max_scroll: 7,
        status_rows: 3,
        status_max_scroll: 14,
    };
    app.controls.update_viewport(viewport);
    app.controls.focus_results(true);
    assert_eq!(app.hint(footer::Action::FocusNext, |_| {}), Some("details"));
    app.key(Tab);
    assert_eq!(app.controls.focus(), Focus::Details);
    app.key(End);
    assert_eq!(app.controls.details_offset(), 7);
    app.key(PageUp);
    assert_eq!(app.controls.details_offset(), 1);
    app.key(Tab);
    assert_eq!(app.controls.focus(), Focus::Status);
    app.key(PageDown);
    assert_eq!(app.controls.status_offset(), 3);
    app.modified(Tab, KeyModifiers::SHIFT);
    assert_eq!(app.controls.focus(), Focus::Details);
    app.controls.update_viewport(Viewport {
        details_max_scroll: 0,
        ..viewport
    });
    assert_eq!(app.controls.focus(), Focus::Results);
    assert_eq!(app.controls.details_offset(), 0);
    assert_eq!(app.hint(footer::Action::FocusNext, |_| {}), Some("status"));
    let event = Event::Key(KeyEvent::new(Char('d'), KeyModifiers::CONTROL));
    assert_eq!(
        app.event(event, |cx| cx.real_rows = true),
        Action::MoveCursor(CursorMove::Relative(4))
    );
}
