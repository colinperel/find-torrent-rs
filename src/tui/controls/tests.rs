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
            Control::Select(_) | Control::Checkbox { .. } => panic!("expected editable input"),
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
        ["all indexers", "[bold red] Name", "YTS", "yt"]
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
    for _ in 0..6 {
        app.key(Tab);
    }
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::MinSeeders));
    assert_eq!(app.paste("bad"), Action::Noop);
    assert_eq!(app.filters.live().effective.min_seeders, 5.into());
    assert!(app.input(ControlId::MinSeeders).invalid);
    app.key(Tab);
    assert_eq!(app.paste("7notavalidunit"), Action::Noop);
    assert!(
        app.controls
            .numeric_error()
            .unwrap()
            .starts_with("min seeders:")
    );
    assert_eq!(
        app.filters.live().effective.max_size_bytes,
        Some((2 << 30).into())
    );
    assert!(app.input(ControlId::MaxSize).invalid);
    assert_eq!(app.key(Enter), Action::Noop);
    app.modified(Tab, KeyModifiers::SHIFT);
    assert_eq!(app.paste("7"), Action::FiltersChanged);
    assert_eq!(app.filters.live().effective.min_seeders, 7.into());
    let error = app.controls.numeric_error().unwrap();
    assert!(error.starts_with("max size:"));
    assert!(!error.contains("notavalidunit"));
    assert_eq!(
        error,
        "max size: unknown size unit '<redacted>'; use one of: b, g, gb, gib, k, kb, kib, m, mb, mib, t, tb, tib"
    );
    app.key(Esc);
    assert!(app.controls.numeric_error().is_none());
    assert_eq!(app.input(ControlId::MaxSize).value, "2G");
    assert_eq!(app.input(ControlId::MinSeeders).value, "7");
    assert!(!app.controls.filter_bar_open());
}

#[test]
fn diagnostics_explain_invalid_drafts_without_echoing_them() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    app.key(Char('f'));
    for draft in ["movies,t", "https://fixture.invalid/?token=synthetic\x1b"] {
        app.paste(draft);
        assert_eq!(
            app.key(Enter),
            Action::NetworkError(concat!(
                "categories: '<redacted>' is neither an integer category id nor one of: ",
                "apps, audio, book, books, console, games, movie, movies, music, other, pc, software, tv, xxx"
            ).into())
        );
        assert!(app.controls.network_dirty(&app.request));
        app.modified(Char('u'), KeyModifiers::CONTROL);
    }
    app.paste("-1");
    assert_eq!(
        app.key(Enter),
        Action::NetworkError("categories: category ids cannot be negative".into())
    );
    app.modified(Char('u'), KeyModifiers::CONTROL);
    app.paste("movies,2000,tv");
    let Action::Search(request) = app.key(Enter) else {
        panic!("valid category aliases and IDs should submit");
    };
    assert_eq!(request.categories, Some(vec![2000.into(), 5000.into()]));

    app.key(Char('f'));
    for _ in 0..7 {
        app.key(Tab);
    }
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::MaxSize));
    assert_eq!(app.paste("7m"), Action::FiltersChanged);
    assert_eq!(app.key(Char('i')), Action::Noop);
    assert!(app.controls.numeric_error().is_some());
    assert_eq!(
        app.filters.live().effective.max_size_bytes,
        Some((7 << 20).into())
    );
    app.key(Char('b'));
    assert!(app.controls.numeric_error().is_none());
    for (draft, error) in [
        (
            "-1G",
            "must be a number with an optional unit, for example '10', '700M', or '4.5GB'",
        ),
        ("0B", "must be a positive size of at least one byte"),
    ] {
        app.modified(Char('u'), KeyModifiers::CONTROL);
        assert_eq!(app.paste(draft), Action::Noop);
        assert_eq!(
            app.controls.numeric_error(),
            Some(format!("max size: {error}").as_str())
        );
    }
}

#[test]
fn browse_applies_only_with_categories_and_restores_mode_preferences_without_network() {
    let mut app = Main::new("Fixture S01");
    assert_eq!(app.filters.live().effective.kind, KindFilter::Packs);
    app.controls.focus_results(true);
    assert_eq!(
        app.key(Char('p')),
        Action::ProtocolSortChanged {
            protocol: ProtocolFilter::Any,
            sort: SortOrder::Newest,
        }
    );
    assert_eq!(
        app.filters.live().effective.protocol_filter,
        ProtocolFilter::Any
    );
    assert_eq!(app.filters.live().effective.sort_order, SortOrder::Newest);
    assert_eq!(app.key(Char('s')), Action::FiltersChanged);
    assert_eq!(app.filters.live().effective.sort_order, SortOrder::Largest);
    assert_eq!(app.key(Char('p')), Action::FiltersChanged);
    assert_eq!(app.filters.live().effective.sort_order, SortOrder::Largest);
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
    assert_eq!(
        app.filters.live().effective.protocol_filter,
        ProtocolFilter::Torrent
    );
    assert_eq!(app.filters.live().effective.sort_order, SortOrder::Seeders);
    assert_eq!(app.filters.live().effective.kind, KindFilter::All);
    assert!(!app.filters.live().season_only);
    app.controls
        .sync_request(&prior, &mut app.filters, &mut app.history);
    app.request = prior;
    assert_eq!(
        app.filters.live().effective.protocol_filter,
        ProtocolFilter::Usenet
    );
    assert_eq!(app.filters.live().effective.sort_order, SortOrder::Largest);
    assert_eq!(app.filters.live().effective.kind, KindFilter::Packs);
    assert_eq!(app.controls.query().value, "Fixture S01");
    assert!(!app.controls.network_dirty(&app.request));
    app.key(Char('f'));
    app.paste("books");
    app.key(Esc);
    assert_eq!(app.key(Char('0')), Action::ResetFilters);
    assert_eq!(app.filters.live().effective.kind, KindFilter::Packs);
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
    launch.effective.resolution = ["2160p".into(), "1080p".into()].into();
    app.filters = ModeFilters::new(launch, false);
    app.controls.focus_results(true);
    app.key(Char('f'));
    for _ in 0..5 {
        app.key(Tab);
    }
    app.key(Enter);
    let menu = app.controls.dropdown().unwrap();
    assert_eq!(menu.options[menu.selected], "2160p,1080p");
    assert_eq!(app.key(Enter), Action::Noop);
    app.key(Esc);
    assert_eq!(app.key(Char('v')), Action::FiltersChanged);
    assert_eq!(
        app.filters.live().effective.resolution,
        ["2160p".into()].into()
    );
    for _ in 0..4 {
        assert_eq!(app.key(Char('v')), Action::FiltersChanged);
    }
    assert!(app.filters.live().effective.resolution.is_empty());
    assert_eq!(app.key(Char('0')), Action::ResetFilters);
    assert_eq!(
        app.filters.live().effective.resolution,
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
    assert_eq!(
        app.key(Enter),
        Action::ProtocolSortChanged {
            protocol: ProtocolFilter::Usenet,
            sort: SortOrder::Newest,
        }
    );
    assert_eq!(
        app.filters.live().effective.protocol_filter,
        ProtocolFilter::Usenet
    );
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
        Action::MoveCursor(CursorMove::HalfPage(4))
    );
}

/// Recorded key events for testing bindings, not a live terminal decoder
/// test. A bare ESC in particular stays pending in the Unix fullscreen
/// decoder; the Esc event here represents a resolved key. Each row: bytes, the
/// event crossterm 0.29 decodes from them (read through a real PTY in raw
/// mode by a separate one-event reader), and the key Textual 7.5's
/// `XTermParser` names for the same bytes (`text` when it does not parse
/// them and types the characters). Rows cover lowercase, capital and
/// alternate-key (`CSI l:U;m u`) encodings under every modifier set, plus
/// the legacy encodings. Repeat and release events are excluded.
type WireKey = (&'static str, KeyCode, KeyModifiers, &'static str);

const WIRE: &[WireKey] = {
    const N: KeyModifiers = KeyModifiers::NONE;
    const S: KeyModifiers = KeyModifiers::SHIFT;
    const C: KeyModifiers = KeyModifiers::CONTROL;
    const A: KeyModifiers = KeyModifiers::ALT;
    const W: KeyModifiers = KeyModifiers::SUPER;
    const CS: KeyModifiers = C.union(S);
    const AS: KeyModifiers = A.union(S);
    const AC: KeyModifiers = A.union(C);
    const SW: KeyModifiers = S.union(W);
    &[
        ("\t", Tab, N, "tab"),
        ("\x1b[Z", BackTab, S, "shift+tab"),
        ("\x1b[9;2u", BackTab, S, "shift+tab"),
        ("\x1b[9u", Tab, N, "tab"),
        ("\r", Enter, N, "enter"),
        ("\x1b[13u", Enter, N, "enter"),
        ("\x1b", Esc, N, "escape"),
        ("\x1b[27u", Esc, N, "escape"),
        ("\x1b[3~", Delete, N, "delete"),
        ("\x1b[3;2~", Delete, S, "shift+delete"),
        ("\x7f", Backspace, N, "backspace"),
        ("\x08", Char('h'), C, "backspace"),
        ("\x1b[127;2u", Backspace, S, "shift+backspace"),
        ("\x1b[104;5u", Char('h'), C, "ctrl+h"),
        ("\x1b[1;2D", Left, S, "shift+left"),
        ("\x1b[1;6D", Left, CS, "ctrl+shift+left"),
        ("\x1b[1;2H", Home, S, "shift+home"),
        ("\x1b[6;2~", PageDown, S, "shift+pagedown"),
        ("\x03", Char('c'), C, "ctrl+c"),
        ("\x12", Char('r'), C, "ctrl+r"),
        ("\x0e", Char('n'), C, "ctrl+n"),
        ("\x10", Char('p'), C, "ctrl+p"),
        ("\n", Char('j'), C, "ctrl+j"),
        (" ", Char(' '), N, "space"),
        ("\x1b[32;2u", Char(' '), S, "shift+space"),
        ("é", Char('é'), N, "é"),
        ("\x0b", Char('k'), C, "ctrl+k"),
        ("\x01", Char('a'), C, "ctrl+a"),
        ("\x1b[97;5u", Char('a'), C, "ctrl+a"),
        ("\x1b[97;6u", Char('a'), CS, "ctrl+shift+a"),
        ("\x1b[65;6u", Char('A'), CS, "ctrl+shift+a"),
        ("\x1b[107;6u", Char('k'), CS, "ctrl+shift+k"),
        ("\x1b[75;6u", Char('K'), CS, "ctrl+shift+k"),
        ("\x1b[99;9u", Char('c'), W, "super+c"),
        ("\x1b[67;9u", Char('C'), W, "super+c"),
        ("\x1b[99:67;10u", Char('C'), W, "text"),
        ("\x1b[99;10u", Char('c'), SW, "shift+super+c"),
        ("y", Char('y'), N, "y"),
        ("Y", Char('Y'), S, "Y"),
        ("\x1by", Char('y'), A, "alt+y"),
        ("\x1bY", Char('Y'), AS, "alt+shift+y"),
        ("\x19", Char('y'), C, "ctrl+y"),
        ("\x1b[121u", Char('y'), N, "y"),
        ("\x1b[89u", Char('Y'), N, "y"),
        ("\x1b[121:89u", Char('y'), N, "text"),
        ("\x1b[121;2u", Char('y'), S, "shift+y"),
        ("\x1b[89;2u", Char('Y'), S, "shift+y"),
        ("\x1b[121:89;2u", Char('Y'), N, "text"),
        ("\x1b[121;3u", Char('y'), A, "alt+y"),
        ("\x1b[89;3u", Char('Y'), A, "alt+y"),
        ("\x1b[121:89;3u", Char('y'), A, "text"),
        ("\x1b[121;4u", Char('y'), AS, "alt+shift+y"),
        ("\x1b[89;4u", Char('Y'), AS, "alt+shift+y"),
        ("\x1b[121:89;4u", Char('Y'), A, "text"),
        ("\x1b[121;5u", Char('y'), C, "ctrl+y"),
        ("\x1b[89;5u", Char('Y'), C, "ctrl+y"),
        ("\x1b[121:89;5u", Char('y'), C, "text"),
        ("\x1b[121;6u", Char('y'), CS, "ctrl+shift+y"),
        ("\x1b[89;6u", Char('Y'), CS, "ctrl+shift+y"),
        ("\x1b[121:89;6u", Char('Y'), C, "text"),
        ("\x1b[121;7u", Char('y'), AC, "alt+ctrl+y"),
        ("\x1b[89;7u", Char('Y'), AC, "alt+ctrl+y"),
        ("\x1b[121:89;7u", Char('y'), AC, "text"),
        ("\x1b[121;9u", Char('y'), W, "super+y"),
        ("\x1b[89;9u", Char('Y'), W, "super+y"),
        ("\x1b[121:89;9u", Char('y'), W, "text"),
        ("\x1b[121;10u", Char('y'), SW, "shift+super+y"),
        ("\x1b[89;10u", Char('Y'), SW, "shift+super+y"),
        ("\x1b[121:89;10u", Char('Y'), W, "text"),
        ("n", Char('n'), N, "n"),
        ("N", Char('N'), S, "N"),
        ("\x1bn", Char('n'), A, "alt+n"),
        ("\x1bN", Char('N'), AS, "alt+shift+n"),
        ("\x1b[110u", Char('n'), N, "n"),
        ("\x1b[78u", Char('N'), N, "n"),
        ("\x1b[110:78u", Char('n'), N, "text"),
        ("\x1b[110;2u", Char('n'), S, "shift+n"),
        ("\x1b[78;2u", Char('N'), S, "shift+n"),
        ("\x1b[110:78;2u", Char('N'), N, "text"),
        ("\x1b[110;3u", Char('n'), A, "alt+n"),
        ("\x1b[78;3u", Char('N'), A, "alt+n"),
        ("\x1b[110:78;3u", Char('n'), A, "text"),
        ("\x1b[110;4u", Char('n'), AS, "alt+shift+n"),
        ("\x1b[78;4u", Char('N'), AS, "alt+shift+n"),
        ("\x1b[110:78;4u", Char('N'), A, "text"),
        ("\x1b[110;5u", Char('n'), C, "ctrl+n"),
        ("\x1b[78;5u", Char('N'), C, "ctrl+n"),
        ("\x1b[110:78;5u", Char('n'), C, "text"),
        ("\x1b[110;6u", Char('n'), CS, "ctrl+shift+n"),
        ("\x1b[78;6u", Char('N'), CS, "ctrl+shift+n"),
        ("\x1b[110:78;6u", Char('N'), C, "text"),
        ("\x1b[110;7u", Char('n'), AC, "alt+ctrl+n"),
        ("\x1b[78;7u", Char('N'), AC, "alt+ctrl+n"),
        ("\x1b[110:78;7u", Char('n'), AC, "text"),
        ("\x1b[110;9u", Char('n'), W, "super+n"),
        ("\x1b[78;9u", Char('N'), W, "super+n"),
        ("\x1b[110:78;9u", Char('n'), W, "text"),
        ("\x1b[110;10u", Char('n'), SW, "shift+super+n"),
        ("\x1b[78;10u", Char('N'), SW, "shift+super+n"),
        ("\x1b[110:78;10u", Char('N'), W, "text"),
        ("q", Char('q'), N, "q"),
        ("Q", Char('Q'), S, "Q"),
        ("\x1bq", Char('q'), A, "alt+q"),
        ("\x1bQ", Char('Q'), AS, "alt+shift+q"),
        ("\x11", Char('q'), C, "ctrl+q"),
        ("\x1b[113u", Char('q'), N, "q"),
        ("\x1b[81u", Char('Q'), N, "q"),
        ("\x1b[113:81u", Char('q'), N, "text"),
        ("\x1b[113;2u", Char('q'), S, "shift+q"),
        ("\x1b[81;2u", Char('Q'), S, "shift+q"),
        ("\x1b[113:81;2u", Char('Q'), N, "text"),
        ("\x1b[113;3u", Char('q'), A, "alt+q"),
        ("\x1b[81;3u", Char('Q'), A, "alt+q"),
        ("\x1b[113:81;3u", Char('q'), A, "text"),
        ("\x1b[113;4u", Char('q'), AS, "alt+shift+q"),
        ("\x1b[81;4u", Char('Q'), AS, "alt+shift+q"),
        ("\x1b[113:81;4u", Char('Q'), A, "text"),
        ("\x1b[113;5u", Char('q'), C, "ctrl+q"),
        ("\x1b[81;5u", Char('Q'), C, "ctrl+q"),
        ("\x1b[113:81;5u", Char('q'), C, "text"),
        ("\x1b[113;6u", Char('q'), CS, "ctrl+shift+q"),
        ("\x1b[81;6u", Char('Q'), CS, "ctrl+shift+q"),
        ("\x1b[113:81;6u", Char('Q'), C, "text"),
        ("\x1b[113;7u", Char('q'), AC, "alt+ctrl+q"),
        ("\x1b[81;7u", Char('Q'), AC, "alt+ctrl+q"),
        ("\x1b[113:81;7u", Char('q'), AC, "text"),
        ("\x1b[113;9u", Char('q'), W, "super+q"),
        ("\x1b[81;9u", Char('Q'), W, "super+q"),
        ("\x1b[113:81;9u", Char('q'), W, "text"),
        ("\x1b[113;10u", Char('q'), SW, "shift+super+q"),
        ("\x1b[81;10u", Char('Q'), SW, "shift+super+q"),
        ("\x1b[113:81;10u", Char('Q'), W, "text"),
        ("d", Char('d'), N, "d"),
        ("D", Char('D'), S, "D"),
        ("\x1bd", Char('d'), A, "alt+d"),
        ("\x1bD", Char('D'), AS, "alt+shift+d"),
        ("\x04", Char('d'), C, "ctrl+d"),
        ("\x1b[100u", Char('d'), N, "d"),
        ("\x1b[68u", Char('D'), N, "d"),
        ("\x1b[100:68u", Char('d'), N, "text"),
        ("\x1b[100;2u", Char('d'), S, "shift+d"),
        ("\x1b[68;2u", Char('D'), S, "shift+d"),
        ("\x1b[100:68;2u", Char('D'), N, "text"),
        ("\x1b[100;3u", Char('d'), A, "alt+d"),
        ("\x1b[68;3u", Char('D'), A, "alt+d"),
        ("\x1b[100:68;3u", Char('d'), A, "text"),
        ("\x1b[100;4u", Char('d'), AS, "alt+shift+d"),
        ("\x1b[68;4u", Char('D'), AS, "alt+shift+d"),
        ("\x1b[100:68;4u", Char('D'), A, "text"),
        ("\x1b[100;5u", Char('d'), C, "ctrl+d"),
        ("\x1b[68;5u", Char('D'), C, "ctrl+d"),
        ("\x1b[100:68;5u", Char('d'), C, "text"),
        ("\x1b[100;6u", Char('d'), CS, "ctrl+shift+d"),
        ("\x1b[68;6u", Char('D'), CS, "ctrl+shift+d"),
        ("\x1b[100:68;6u", Char('D'), C, "text"),
        ("\x1b[100;7u", Char('d'), AC, "alt+ctrl+d"),
        ("\x1b[68;7u", Char('D'), AC, "alt+ctrl+d"),
        ("\x1b[100:68;7u", Char('d'), AC, "text"),
        ("\x1b[100;9u", Char('d'), W, "super+d"),
        ("\x1b[68;9u", Char('D'), W, "super+d"),
        ("\x1b[100:68;9u", Char('d'), W, "text"),
        ("\x1b[100;10u", Char('d'), SW, "shift+super+d"),
        ("\x1b[68;10u", Char('D'), SW, "shift+super+d"),
        ("\x1b[100:68;10u", Char('D'), W, "text"),
        ("\x1b[13;2u", Enter, S, "shift+enter"),
        ("\x1b[13;3u", Enter, A, "alt+enter"),
        ("\x1b[13;4u", Enter, AS, "alt+shift+enter"),
        ("\x1b[13;5u", Enter, C, "ctrl+enter"),
        ("\x1b[13;6u", Enter, CS, "ctrl+shift+enter"),
        ("\x1b[13;7u", Enter, AC, "alt+ctrl+enter"),
        ("\x1b[13;9u", Enter, W, "super+enter"),
        ("\x1b[13;10u", Enter, SW, "shift+super+enter"),
        ("\x1b[27;2u", Esc, S, "shift+escape"),
        ("\x1b[27;3u", Esc, A, "alt+escape"),
        ("\x1b[27;4u", Esc, AS, "alt+shift+escape"),
        ("\x1b[27;5u", Esc, C, "ctrl+escape"),
        ("\x1b[27;6u", Esc, CS, "ctrl+shift+escape"),
        ("\x1b[27;7u", Esc, AC, "alt+ctrl+escape"),
        ("\x1b[27;9u", Esc, W, "super+escape"),
        ("\x1b[27;10u", Esc, SW, "shift+super+escape"),
        ("\x1b[63;2u", Char('?'), S, "shift+question_mark"),
        ("\x1b[63;3u", Char('?'), A, "alt+question_mark"),
        ("\x1b[63;4u", Char('?'), AS, "alt+shift+question_mark"),
        ("\x1b[63;5u", Char('?'), C, "ctrl+question_mark"),
        ("\x1b[63;6u", Char('?'), CS, "ctrl+shift+question_mark"),
        ("\x1b[63;7u", Char('?'), AC, "alt+ctrl+question_mark"),
        ("\x1b[63;9u", Char('?'), W, "super+question_mark"),
        ("\x1b[63;10u", Char('?'), SW, "shift+super+question_mark"),
        ("?", Char('?'), N, "question_mark"),
        ("\x1b?", Char('?'), A, "question_mark"),
        ("\x1b\r", Enter, A, "enter"),
        ("\x1b[63u", Char('?'), N, "question_mark (no text)"),
        ("\x1b[47:63;2u", Char('?'), N, "text"),
        ("\x1b[97:65;6u", Char('A'), C, "text"),
        ("\x1b[121::121u", Char('y'), N, "text"),
        ("\x1b[121:89:121;2u", Char('Y'), N, "text"),
        ("\x1b[121;1u", Char('y'), N, "y"),
        ("\x1b[121;1:1u", Char('y'), N, "text"),
        ("\x1b[121;1;121u", Char('y'), N, "text"),
        ("\x1b[121;2;89u", Char('y'), S, "text"),
    ]
};

/// Where crossterm cannot tell apart what Textual distinguishes, as
/// (bytes, logical key in Textual's naming, why). Everything else names
/// Textual's key or is inert on our side. None of these reaches a lowercase
/// binding from an encoding that carries Shift.
const RESIDUALS: &[(&str, &str, &str)] = {
    /// Decoded exactly as a legacy key, whose reading wins: `CSI 68;2u`
    /// is legacy `D`, `CSI 104;5u` legacy ^H (Backspace), `CSI 63u` and the
    /// alternate `CSI 47:63;2u` legacy `?` (typed in the editor, where
    /// Textual types nothing for `CSI 63u`).
    const LEGACY: &str = "legacy";
    /// A bare or Ctrl/Super capital (`CSI 68u`, Textual's `d`; `CSI 81;5u`,
    /// Textual's ctrl+q) is also how crossterm reports Shift's alternate
    /// key (`CSI 100:68;2u`), so it stays the capital: conservative.
    const CAPITAL: &str = "capital";
    /// Fields crossterm reads and drops on an unshifted key (an alternate
    /// without Shift, a base-layout key, an event type, associated text):
    /// exactly the plain key's event, so it acts as that key.
    const UNSHIFTED: &str = "unshifted";
    /// ESC before `?` or CR: crossterm reports Alt, Textual drops the ESC;
    /// the Alt chord stays inert: conservative.
    const ALT: &str = "alt";
    &[
        ("\x1b[104;5u", "backspace", LEGACY),
        ("\x1b[67;9u", "super+C", CAPITAL),
        ("\x1b[89u", "Y", CAPITAL),
        ("\x1b[121:89u", "y", UNSHIFTED),
        ("\x1b[89;2u", "Y", LEGACY),
        ("\x1b[121:89;2u", "Y", CAPITAL),
        ("\x1b[78u", "N", CAPITAL),
        ("\x1b[110:78u", "n", UNSHIFTED),
        ("\x1b[78;2u", "N", LEGACY),
        ("\x1b[110:78;2u", "N", CAPITAL),
        ("\x1b[78;5u", "ctrl+N", CAPITAL),
        ("\x1b[110:78;5u", "ctrl+n", UNSHIFTED),
        ("\x1b[81u", "Q", CAPITAL),
        ("\x1b[113:81u", "q", UNSHIFTED),
        ("\x1b[81;2u", "Q", LEGACY),
        ("\x1b[113:81;2u", "Q", CAPITAL),
        ("\x1b[81;5u", "ctrl+Q", CAPITAL),
        ("\x1b[113:81;5u", "ctrl+q", UNSHIFTED),
        ("\x1b[68u", "D", CAPITAL),
        ("\x1b[100:68u", "d", UNSHIFTED),
        ("\x1b[68;2u", "D", LEGACY),
        ("\x1b[100:68;2u", "D", CAPITAL),
        ("\x1b[68;5u", "ctrl+D", CAPITAL),
        ("\x1b[100:68;5u", "ctrl+d", UNSHIFTED),
        ("\x1b?", "alt+question_mark", ALT),
        ("\x1b\r", "alt+enter", ALT),
        ("\x1b[63u", "question_mark", LEGACY),
        ("\x1b[47:63;2u", "question_mark", LEGACY),
        ("\x1b[121::121u", "y", UNSHIFTED),
        ("\x1b[121:89:121;2u", "Y", CAPITAL),
        ("\x1b[121;1:1u", "y", UNSHIFTED),
        ("\x1b[121;1;121u", "y", UNSHIFTED),
    ]
};

/// The logical key in Textual's naming (`alt+ctrl+shift+super+key`).
fn textual_name((code, mods): (KeyCode, KeyModifiers)) -> String {
    let key = match code {
        Char(' ') => "space".to_owned(),
        Char('?') => "question_mark".to_owned(),
        Char(c) => c.to_string(),
        BackTab => "tab".to_owned(),
        Esc => "escape".to_owned(),
        PageDown => "pagedown".to_owned(),
        other => format!("{other:?}").to_lowercase(),
    };
    let mods = if code == BackTab {
        mods | KeyModifiers::SHIFT
    } else {
        mods
    };
    let mut name = String::new();
    for (flag, prefix) in [
        (KeyModifiers::ALT, "alt+"),
        (KeyModifiers::CONTROL, "ctrl+"),
        (KeyModifiers::SHIFT, "shift+"),
        (KeyModifiers::SUPER, "super+"),
    ] {
        if mods.contains(flag) {
            name.push_str(prefix);
        }
    }
    name + &key
}

/// Whether any TUI binding or the editor acts on a key so named.
fn bound(name: &str) -> bool {
    name.chars().count() == 1
        || name.starts_with("question_mark")
        || [
            "text",
            "space",
            "enter",
            "escape",
            "tab",
            "shift+tab",
            "backspace",
            "delete",
            "left",
            "right",
            "home",
            "end",
            "up",
            "down",
            "pageup",
            "pagedown",
            "shift+left",
            "shift+right",
            "shift+home",
            "shift+end",
            "ctrl+left",
            "ctrl+right",
            "ctrl+shift+left",
            "ctrl+shift+right",
            "ctrl+a",
            "ctrl+e",
            "ctrl+d",
            "ctrl+w",
            "ctrl+u",
            "ctrl+f",
            "ctrl+k",
            "ctrl+x",
            "ctrl+c",
            "ctrl+v",
            "ctrl+q",
            "ctrl+r",
            "ctrl+n",
            "ctrl+p",
            "ctrl+shift+a",
            "super+c",
        ]
        .contains(&name)
}

fn logical((code, mods): (KeyCode, KeyModifiers)) -> (KeyCode, KeyModifiers) {
    bindings::logical_key(&KeyEvent::new(code, mods)).expect("a press")
}

// R3: every recorded encoding either names Textual's key, is inert on both
// sides, or is a listed residual; no residual goes stale.
#[test]
fn wire_keys_name_textual_keys_except_listed_residuals() {
    let mut differ = Vec::new();
    for &(bytes, code, mods, textual) in WIRE {
        let ours = textual_name(logical((code, mods)));
        // Textual leaves an encoding it cannot parse as typed characters;
        // where ours is inert instead, that is no binding on our side.
        let unparsed_inert = textual == "text" && !bound(&ours);
        if ours != textual && (bound(&ours) || bound(textual)) && !unparsed_inert {
            differ.push((bytes, ours));
        }
    }
    let listed: Vec<(&str, String)> = RESIDUALS
        .iter()
        .map(|&(bytes, ours, _)| (bytes, ours.to_owned()))
        .collect();
    assert_eq!(differ, listed);
    let release = KeyEvent::new_with_kind_and_state(
        Char('y'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
        KeyEventState::NONE,
    );
    assert_eq!(bindings::logical_key(&release), None);
}

/// Whether the bytes say Shift was held: a legacy capital (optionally after
/// ESC), or a CSI-u modifier parameter with the Shift bit.
fn carries_shift(bytes: &str) -> bool {
    if let Some(body) = bytes
        .strip_prefix("\x1b[")
        .and_then(|b| b.strip_suffix('u'))
    {
        return body
            .split(';')
            .nth(1)
            .and_then(|field| field.split(':').next()?.parse::<u8>().ok())
            .is_some_and(|m| (m - 1) & 1 == 1);
    }
    let last = bytes.trim_start_matches('\x1b');
    last.chars().count() == 1 && last.chars().all(char::is_uppercase)
}

// R3: no encoding carrying Shift, in lowercase, capital or alternate form,
// reaches a lowercase letter binding (`y` confirms a grab, `d` starts one,
// Ctrl+q quits) or a plain Enter or Esc.
#[test]
fn no_shifted_encoding_reaches_a_lowercase_binding() {
    let mut shifted = 0;
    for &(bytes, code, mods, textual) in WIRE {
        if !carries_shift(bytes) {
            continue;
        }
        shifted += 1;
        let key = logical((code, mods));
        let lowercase = matches!(key.0, Char(c) if c.is_lowercase())
            && (key.1 - KeyModifiers::CONTROL).is_empty();
        let plain = matches!(key, (Enter | Esc, m) if m.is_empty());
        assert!(!lowercase && !plain, "{bytes:?} ({textual}) -> {key:?}");
    }
    assert_eq!(shifted, 81, "every shifted row is checked");
}

// R2: Textual `Input` binds an exact table; a chord it does not name
// (Shift+Delete, Ctrl+Shift+K, an explicitly shifted letter, Alt+letter)
// leaves the value and selection alone.
#[test]
fn the_editor_takes_only_textual_input_chords() {
    let shift = KeyModifiers::SHIFT;
    let ctrl_shift = KeyModifiers::CONTROL.union(shift);
    let mut app = Main::new("et");
    assert_eq!(
        app.controls.query().selection,
        Some((0, 2)),
        "selected on focus"
    );
    for &(bytes, code, mods, textual) in WIRE {
        if bound(&textual_name(logical((code, mods)))) {
            continue;
        }
        let mut probe = Main::new("et");
        probe.modified(code, mods);
        assert_eq!(probe.controls.query().value, "et", "{bytes:?} {textual}");
        assert_eq!(probe.controls.query().selection, Some((0, 2)), "{textual}");
    }
    for (code, mods) in [
        (Char('e'), ctrl_shift),
        (Char('d'), ctrl_shift),
        (Char('w'), ctrl_shift),
        (Char('u'), ctrl_shift),
        (Char('x'), ctrl_shift),
        (Char('v'), ctrl_shift),
        (Home, KeyModifiers::ALT),
        (End, KeyModifiers::CONTROL.union(KeyModifiers::ALT)),
    ] {
        app.modified(code, mods);
        assert_eq!(app.controls.query().value, "et", "{code:?} {mods:?}");
        assert_eq!(app.controls.query().selection, Some((0, 2)));
    }
    // The chords Textual does bind still work.
    for code in [Char('a'), Char('A')] {
        app.key(End);
        app.modified(code, ctrl_shift);
        assert_eq!(
            app.controls.query().selection,
            Some((0, 2)),
            "ctrl+shift+{code}"
        );
    }
    app.modified(Char('Y'), shift);
    assert_eq!(app.controls.query().value, "Y", "a legacy capital is text");
    app.modified(Char('h'), KeyModifiers::CONTROL);
    assert_eq!(app.controls.query().value, "", "legacy ^H is backspace");
    app.paste("abc");
    app.modified(Left, shift);
    app.modified(Home, shift);
    assert_eq!(app.controls.query().selection, Some((0, 2)));
    app.modified(Delete, KeyModifiers::NONE);
    assert_eq!(app.controls.query().value, "c");
}

// R2/R3: on the results, legacy `D` (D + Shift) opens the grab log, but an
// explicitly shifted lowercase letter is neither `d` nor `D`. A capital is
// never its lowercase letter, so no encoding of Shift+d starts a grab and
// Ctrl+Shift+q's alternate encoding is not the quit shortcut.
#[test]
fn results_bindings_take_the_exact_logical_key() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    let rows = |cx: &mut Context<'_>| {
        cx.real_rows = true;
        cx.has_grab_log = true;
    };
    let mut press = |code, mods| {
        let action = app.event(Event::Key(KeyEvent::new(code, mods)), rows);
        app.controls.focus_results(true);
        action
    };
    let wire = |raw: &str| {
        let &(_, code, mods, _) = WIRE.iter().find(|row| row.0 == raw).expect(raw);
        (code, mods)
    };
    for (raw, expected) in [
        ("d", Action::Grab),
        ("\x1b[100u", Action::Grab),
        ("D", Action::GrabLog),
        ("\x1b[68;2u", Action::GrabLog),
        ("\x1b[68u", Action::GrabLog),
        ("\x1b[100:68;2u", Action::GrabLog),
        ("\x1b[100;2u", Action::Noop),
        ("\x11", Action::Quit),
        ("\x1b[113;5u", Action::Quit),
        ("\x1b[81;5u", Action::Noop),
        ("\x1b[113:81;6u", Action::Noop),
        ("\x1b[113;6u", Action::Noop),
    ] {
        let (code, mods) = wire(raw);
        assert_eq!(press(code, mods), expected, "{raw:?}");
    }
    for &(bytes, code, mods, textual) in WIRE {
        if !bound(&textual_name(logical((code, mods)))) {
            assert_eq!(press(code, mods), Action::Noop, "{bytes:?} {textual}");
        }
    }
}

#[test]
fn category_picker_dropdown_sets_alias_and_submits_browse() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    assert_eq!(app.key(Char('b')), Action::Noop);
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::Categories));
    assert_eq!(app.key(Down), Action::Noop);
    let menu = app.controls.dropdown().expect("category picker open");
    assert_eq!(menu.options[0], "Movies (2000)");
    assert_eq!(menu.options[1], "TV (5000)");
    assert!(!menu.options.iter().any(|opt| opt == "All categories"));
    assert_eq!(menu.selected, 0);
    // Accepting the default option in browse mode immediately fills a valid category.
    assert_eq!(app.key(Enter), Action::Noop);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.input(ControlId::Categories).value, "movies");
    let Action::Search(request) = app.key(Enter) else {
        panic!("Enter on categories should submit browse");
    };
    assert!(request.browse);
    assert_eq!(request.categories, Some(vec![2000.into()]));
    assert_eq!(request.label(), "Browsing · Movies (2000)");
}

#[test]
fn category_picker_keeps_all_for_search_and_preserves_custom_drafts() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    assert_eq!(app.key(Char('f')), Action::Noop);
    assert_eq!(app.key(Down), Action::Noop);
    let menu = app.controls.dropdown().expect("search category picker");
    assert_eq!(menu.options[0], "All categories");
    assert_eq!(menu.options[1], "Movies (2000)");
    assert_eq!(menu.selected, 0);
    assert_eq!(app.key(Esc), Action::Noop);

    // Custom single subcategory and multi-ID drafts stay highlighted and preserved on Enter.
    for (draft, expected_label) in [
        ("2040", "cat 2040"),
        ("movies,tv", "Movies (2000), TV (5000)"),
    ] {
        app.modified(Char('u'), KeyModifiers::CONTROL);
        app.paste(draft);
        assert_eq!(app.key(Down), Action::Noop);
        let menu = app.controls.dropdown().expect("custom draft picker");
        assert_eq!(menu.options[menu.selected], expected_label);
        assert_eq!(app.key(Enter), Action::Noop);
        assert_eq!(app.input(ControlId::Categories).value, draft);
    }

    // Invalid/partial draft is never offered as a choice; Esc preserves it, Enter picks the highlighted valid category.
    assert_eq!(app.key(Esc), Action::Noop);
    assert_eq!(app.key(Char('b')), Action::Noop);
    app.modified(Char('u'), KeyModifiers::CONTROL);
    app.paste("mov");
    assert_eq!(app.key(Down), Action::Noop);
    let menu = app
        .controls
        .dropdown()
        .expect("invalid draft browse picker");
    assert!(!menu.options.iter().any(|opt| opt == "mov"));
    assert_eq!(menu.options[menu.selected], "Movies (2000)");
    assert_eq!(app.key(Esc), Action::Noop);
    assert_eq!(app.input(ControlId::Categories).value, "mov");
    assert_eq!(app.key(Down), Action::Noop);
    assert_eq!(app.key(Enter), Action::Noop);
    assert_eq!(app.input(ControlId::Categories).value, "movies");
    let Action::Search(request) = app.key(Enter) else {
        panic!("Enter should submit browse for Movies (2000)");
    };
    assert!(request.browse);
    assert_eq!(request.categories, Some(vec![2000.into()]));
}

#[test]
fn boolean_filters_render_as_checkboxes_toggled_by_space_without_dropdown() {
    let mut app = Main::new("fixture");
    app.controls.focus_results(true);
    app.key(Char('f'));
    // Tab 9 times from Categories -> HideLibrary (index 9).
    for _ in 0..9 {
        app.key(Tab);
    }
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::HideLibrary));
    let before = app.filters.live().hide_in_library;
    assert_eq!(app.key(Char(' ')), Action::FiltersChanged);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.filters.live().hide_in_library, !before);

    app.key(Tab);
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::EnglishOnly));
    let before_eng = app.filters.live().effective.english_only;
    assert_eq!(app.key(Enter), Action::FiltersChanged);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.filters.live().effective.english_only, !before_eng);

    app.key(Tab);
    assert_eq!(app.controls.focus(), Focus::Control(ControlId::HideSuspect));
    let before_sus = app.filters.live().effective.hide_suspect;
    assert_eq!(app.key(Char(' ')), Action::FiltersChanged);
    assert!(app.controls.dropdown().is_none());
    assert_eq!(app.filters.live().effective.hide_suspect, !before_sus);
}
