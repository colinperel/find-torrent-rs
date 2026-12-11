use super::{Body, Control, ControlId, Controls, Dropdown, Focus, Input, View, render};
use crate::{
    models::{ProtocolFilter, Release, ReleaseProtocol, SortOrder},
    results::Suspicion,
    tui::{
        footer::{Action, Hint},
        lines::{self, Summary},
        presentation::{ERROR, MUTED, wrap_text},
        rows::RowModel,
        state::{SearchOutcome, SearchRequest, TuiFilters},
        table_view::{GroupBadge, TableRow, TableView},
    },
};
use chrono::{TimeZone, Utc};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

fn view<'a>(body: Body<'a>, hints: &'a [Hint<'a>]) -> View<'a> {
    View {
        splash: false,
        query: Input::default(),
        controls: None,
        dropdown: None,
        focus: Focus::Results,
        body,
        header: Line::raw("find-torrent"),
        chips: Line::default(),
        show_status: Line::default(),
        summary: Line::default(),
        selection: Line::default(),
        status: &[],
        details: &[],
        status_offset: 0,
        details_offset: 0,
        status_tall: false,
        hints,
        no_color: false,
        covered: false,
    }
}
fn row(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
}

fn fixture_release() -> Release {
    Release {
        title: "架空 Movie.2024.2160p.WEB-DL.DV.HDR10+.HEVC.DDP5.1-GROUP".into(),
        indexer: "Fixture Indexer\x1b[31m".into(),
        protocol: ReleaseProtocol::Torrent,
        seeders: Some(481.into()),
        size_bytes: Some((5u64 << 30).into()),
        published: None,
        info_hash: Some("SYNTHETIC-HASH".into()),
        guid: Some("synthetic-guid".into()),
        indexer_id: Some(1.into()),
        leechers: Some(50.into()),
        files: Some(2.into()),
        category: Some("Movies".into()),
        magnet_url: None,
        download_url: None,
        info_url: None,
    }
}

#[test]
fn zero_result_screen_distinguishes_missing_and_filtered_exact_listings() {
    let request = SearchRequest::new("Fixture Show S01E03", false, None, None);
    let filters = TuiFilters::new(ProtocolFilter::Any, SortOrder::Seeders, 1000.into(), None);
    let mut rows = RowModel::new(20, true);
    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    for (releases, expected) in [
        (vec![], "no returned title confirms this show and episode"),
        (
            vec![fixture_release(), fixture_release()],
            "2 exact listings; none pass the filters",
        ),
    ] {
        let mut outcome = SearchOutcome::new(request.clone(), releases, None);
        outcome.other_episodes = 2;
        rows.derive(Some(outcome), &filters);
        let pane = lines::zero_results_text(&request, &rows, &filters);
        let view = view(Body::Pane(&pane), &[]);
        term.draw(|frame| {
            render(frame, &view);
        })
        .unwrap();
        assert!(
            (0..16).any(|y| row(term.backend().buffer(), y).contains(expected)),
            "{expected}"
        );
    }
}

#[test]
fn ordinary_frames_keep_the_gutters_decision_lines_and_footer() {
    let hints = [
        Hint {
            action: Action::Quit,
            key: "q",
            label: "quit",
        },
        Hint {
            action: Action::Grab,
            key: "d",
            label: "grab",
        },
    ];
    let mut term = Terminal::new(TestBackend::new(80, 25)).unwrap();
    let splash_pane = lines::splash_text(None, Some(2), None);
    let mut splash = view(Body::Pane(&splash_pane), &[]);
    splash.splash = true;
    splash.focus = Focus::Query;
    splash.query.placeholder = "search — Enter runs it";
    term.draw(|frame| {
        render(frame, &splash);
    })
    .unwrap();
    assert!(row(term.backend().buffer(), 1).contains("/  search — Enter runs it"));
    assert_eq!(
        row(term.backend().buffer(), 3).trim_start().trim_end(),
        "██████   ██████"
    );

    let outcome = SearchOutcome::new(
        SearchRequest::new("Movie", false, None, None),
        vec![fixture_release()],
        None,
    );
    let release = outcome.listings().next().unwrap().release.as_ref();
    let now = Utc.with_ymd_and_hms(2026, 10, 17, 12, 0, 0).unwrap();
    let rows = [TableRow {
        release,
        position: 1,
        picked: true,
        grabbed: false,
        suspect: true,
        in_library: true,
        group: GroupBadge::Head {
            size: 3,
            expanded: false,
            folded_picks: 2,
        },
    }];
    let source = TableView {
        rows: &rows,
        now,
        show_protocol: false,
        show_library: true,
        library_pending: false,
        settled: true,
        skeleton: false,
        sort_order: SortOrder::Quality,
    };
    let base = source.columns(160);
    let waiting = TableView {
        settled: false,
        ..source
    }
    .columns(160);
    assert!(base.quality > waiting.quality);
    assert!(!source.columns(99).layout.show_indexer);
    assert!(source.columns(100).layout.show_indexer);
    assert_eq!(source.columns(120).layout.title, 42);
    assert!(
        !TableView {
            show_protocol: true,
            ..source
        }
        .columns(120)
        .layout
        .show_quality
    );
    let table = source.prepare(80);
    let details = lines::details_text(
        release,
        Some("Movie (2024)"),
        Some(&Suspicion::Archive("rar")),
        80,
        now,
    );
    let mut status = vec![Line::styled("first failure", ERROR)];
    status.extend((1..=12).map(|i| Line::raw(format!("warning {i}"))));
    let mut results = view(
        Body::Table {
            table: &table,
            cursor: Some(0),
            offset: 0,
        },
        &hints,
    );
    results.summary = lines::summary_line(
        80,
        Summary {
            visible: 1,
            received: 3,
            folded: 2,
            reasons: &[],
            in_library: 1,
            suspects: 1,
            airdates_failed: false,
        },
    );
    results.selection = lines::selection_text(&[release], 1);
    results.details = &details;
    results.no_color = true;
    let mut measured = None;
    term.draw(|frame| {
        measured = Some(render(frame, &results));
    })
    .unwrap();
    let plan = measured.unwrap();
    let buf = term.backend().buffer();
    assert!(row(buf, plan.summary.y).contains("1 of 3 · 2 folded (z) · 1 in library"));
    assert!(row(buf, plan.body.y).contains("Res▼"));
    let result_y = plan.body.y + 1;
    assert!(row(buf, result_y).contains("▪◆ ▸3 [2 alts picked]"));
    assert!(row(buf, result_y).contains("2160p"));
    assert!(buf[(5, result_y)].modifier.contains(Modifier::REVERSED));
    assert!(
        row(buf, plan.selection.y + 1).contains("▪ 1 selected · 5.00 GiB · 1 already in library")
    );
    assert!(
        (plan.details.y..plan.details.bottom())
            .any(|y| row(buf, y).contains("infohash  SYNTHETIC-HASH"))
    );
    assert!(
        buf.content()
            .iter()
            .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset)
    );
    assert!(
        buf.content()
            .iter()
            .all(|cell| !cell.symbol().contains('\x1b'))
    );

    // The old prepared table is reused when details and the status viewport
    // change height, even while the status footer follows focus.
    results.selection = Line::default();
    results.status = &status;
    results.status_tall = true;
    results.status_offset = status.len();
    results.focus = Focus::Status;
    term.backend_mut().resize(80, 14);
    term.draw(|frame| {
        measured = Some(render(frame, &results));
    })
    .unwrap();
    let short = measured.unwrap();
    assert_eq!(short.details.height, 6);
    assert_eq!(short.table_body_rows, 1);
    assert!(short.status_max_scroll > 0);
    let buf = term.backend().buffer();
    assert!(row(buf, short.status.bottom() - 1).contains("warning 12"));
    assert_eq!(row(buf, short.footer.y).trim(), "d grab  q quit");
    assert!(
        !buf[(5, short.body.y + 1)]
            .modifier
            .contains(Modifier::REVERSED)
    );
}

#[test]
fn full_width_numbers_fill_their_table_cells() {
    let mut release = fixture_release();
    release.seeders = Some(12_345.into());
    release.leechers = Some(23_456.into());
    let rows = [TableRow {
        release: &release,
        position: 1234,
        picked: true,
        grabbed: false,
        suspect: false,
        in_library: false,
        group: GroupBadge::None,
    }];
    for width in [80, 110, 120, 140] {
        let source = TableView {
            rows: &rows,
            sort_order: SortOrder::Seeders,
            show_protocol: false,
            show_library: false,
            library_pending: false,
            skeleton: false,
            settled: true,
            now: Utc.with_ymd_and_hms(2026, 10, 17, 12, 0, 0).unwrap(),
        };
        let table = source.prepare(usize::from(width));
        let view = view(
            Body::Table {
                table: &table,
                cursor: None,
                offset: 0,
            },
            &[],
        );
        let mut term = Terminal::new(TestBackend::new(width, 12)).unwrap();
        term.draw(|frame| {
            render(frame, &view);
        })
        .unwrap();
        let y = view.measure(term.get_frame().area()).body.y + 1;
        let release = row(term.backend().buffer(), y);
        assert!(release.starts_with("1234 ▪"), "{width}: {release}");
        let counts = if width >= 110 {
            "12,34523,456"
        } else {
            "12,345"
        };
        assert!(release.contains(counts), "{width}: {release}");
    }
}

#[test]
fn secondary_chrome_inherits_muted_color_without_overriding_spans() {
    let mut view = view(Body::Pane(&[]), &[]);
    view.header = Line::raw("header");
    view.chips = Line::styled(" chip ", Style::new().add_modifier(Modifier::REVERSED));
    view.show_status = Line::from(vec![Span::raw("show "), Span::styled("warning", ERROR)]);
    view.summary = Line::styled("1 of 2", Style::new().add_modifier(Modifier::BOLD));
    let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
    for no_color in [false, true] {
        view.no_color = no_color;
        let layout = view.measure(term.get_frame().area());
        term.draw(|frame| {
            render(frame, &view);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let fg = |style: Style| {
            if no_color {
                Color::Reset
            } else {
                style.fg.unwrap()
            }
        };
        let chip = &buf[(2, layout.chips.y)];
        let show = &buf[(1, layout.show_status.y)];
        let warning = &buf[(6, layout.show_status.y)];
        let summary = &buf[(1, layout.summary.y)];
        assert_eq!(buf[(1, layout.header.y)].fg, Color::Reset);
        assert_eq!((chip.fg, show.fg), (fg(MUTED), fg(MUTED)));
        assert_eq!(summary.fg, Color::Reset);
        assert_eq!(warning.fg, fg(ERROR));
        assert!(chip.modifier.contains(Modifier::REVERSED));
        assert!(summary.modifier.contains(Modifier::BOLD));
    }
}

#[test]
fn filter_grid_focus_and_dropdown_are_drawn_without_text_overlap() {
    let pane = lines::error_text("Indexer unavailable", true);
    let hints = [Hint {
        action: Action::Back,
        key: "esc",
        label: "close",
    }];
    let fields = Controls {
        fields: [
            Control::Input(Input {
                value: "movies",
                ..Input::default()
            }),
            Control::Select("all indexers".into()),
            Control::Select("protocol: torrent with an extended label".into()),
            Control::Select("sort: quality".into()),
            Control::Select("hide in-lib: on".into()),
            Control::Input(Input {
                value: "5a界",
                cursor: "5a界".len(),
                selection: Some((1, "5a界".len())),
                invalid: true,
                ..Input::default()
            }),
            Control::Input(Input {
                placeholder: "10G",
                ..Input::default()
            }),
            Control::Input(Input {
                placeholder: "contains",
                ..Input::default()
            }),
            Control::Select("english-only: on".into()),
            Control::Select("kind: all".into()),
            Control::Select("res: all".into()),
            Control::Select("hide suspect: on".into()),
        ],
        network_hint: true,
    };
    let mut view = view(Body::Pane(&pane), &hints);
    view.focus = Focus::Control(ControlId::MinSeeders);
    view.no_color = true;
    view.controls = Some(&fields);
    let mut term = Terminal::new(TestBackend::new(80, 15)).unwrap();
    term.draw(|frame| {
        render(frame, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    for y in 2..6 {
        assert_eq!(buf[(1, y)].symbol(), if y == 4 { "s" } else { "│" });
    }
    assert!(row(buf, 2).contains("⚠ Enter applies"));
    let grid = row(buf, 3);
    assert_eq!(
        grid.chars()
            .enumerate()
            .filter_map(|(i, c)| (c == '│').then_some(i))
            .collect::<Vec<_>>(),
        [1, 25, 27, 51, 53, 78]
    );
    assert!(
        grid.contains("protocol: torrent wi… ▼│ │sort: quality"),
        "{grid}"
    );
    assert!(row(buf, 4).contains("seed ≥ │5a界"));
    assert!(
        buf[(9, 4)]
            .modifier
            .contains(Modifier::UNDERLINED | Modifier::REVERSED)
    );
    assert!(buf[(10, 4)].modifier.contains(Modifier::UNDERLINED));
    assert!(!buf[(10, 4)].modifier.contains(Modifier::REVERSED));
    let options = [
        "protocol: torrent".into(),
        "protocol: any".into(),
        "protocol: usenet".into(),
    ];
    view.focus = Focus::Control(ControlId::Protocol);
    view.dropdown = Some(Dropdown {
        control: ControlId::Protocol,
        options: &options,
        selected: 1,
        offset: 0,
    });
    term.draw(|frame| {
        render(frame, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    assert!(row(buf, 6).contains("protocol: any"));
    assert!(buf[(3, 6)].modifier.contains(Modifier::REVERSED));
    assert_eq!(row(buf, 14).trim(), "esc close");

    let indexers: Vec<_> = (1..=25).map(|i| format!("Fixture indexer {i}")).collect();
    view.focus = Focus::Control(ControlId::Indexer);
    view.dropdown = Some(Dropdown {
        control: ControlId::Indexer,
        options: &indexers,
        selected: 24,
        offset: 0,
    });
    term.backend_mut().resize(80, 36);
    let mut layout = None;
    term.draw(|frame| {
        layout = Some(render(frame, &view));
    })
    .unwrap();
    let layout = layout.unwrap();
    assert_eq!((layout.dropdown.height, layout.dropdown_rows), (12, 10));
    assert!(
        row(term.backend().buffer(), layout.dropdown.bottom() - 2).contains("Fixture indexer 25")
    );

    let status = [Line::styled("long warning", ERROR)];
    view.status = &status;
    view.status_tall = true;
    view.details = &pane;
    for width in (0..=12).chain([71, 72, 79, 80, 99, 100, 101, 120, 140]) {
        for height in [0, 1, 2, 3, 5, 7, 12, 24] {
            term.backend_mut().resize(width, height);
            term.draw(|frame| {
                render(frame, &view);
            })
            .unwrap();
            assert!(
                term.backend()
                    .buffer()
                    .content
                    .iter()
                    .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset),
                "{width}×{height}"
            );
        }
    }
}

#[test]
fn wrapped_widths_keep_the_status_separator_and_wide_words() {
    let text = Line::from(ratatui::text::Span::raw("界界 · codec\nAB.界界.字-CD"));
    let wrapped = wrap_text(&text, 7);
    assert_eq!(
        wrapped.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["界界 ·", "codec", "AB.", "界界.", "字-CD"]
    );
}

#[test]
fn owned_banners_preserve_hidden_count_and_action_at_narrow_widths() {
    let long_film = "An Extraordinarily Long Film Title That Exceeds Normal Width (2024)";
    let film_banner = lines::owned_banner(78, Some(long_film), 12);
    let film_text = film_banner.to_string();
    assert!(crate::formatting::cell_len(&film_text) <= 78, "{film_text}");
    assert!(
        film_text.contains("12 releases hidden · l show"),
        "{film_text}"
    );
    assert!(film_text.starts_with("◆ An Extraordinarily"), "{film_text}");

    let long_tv = "VisionQuest · S01E01–E08 owned · S01E09–E12 aired (latest aired 2026-10-20)";
    let show_banner = lines::owned_show_banner(78, long_tv, 9);
    let show_text = show_banner.to_string();
    assert!(crate::formatting::cell_len(&show_text) <= 78, "{show_text}");
    assert!(
        show_text.contains("9 releases hidden · l show"),
        "{show_text}"
    );
    assert!(show_text.starts_with("◆ VisionQuest"), "{show_text}");
    assert_eq!(
        lines::owned_show_banner_overhead(9),
        crate::formatting::cell_len("◆  — 9 releases hidden · l show")
    );

    // Narrow fallback (48 cells, 50-col terminal) keeps count and `l show`.
    let narrow_film = lines::owned_banner(48, Some(long_film), 12).to_string();
    assert!(
        crate::formatting::cell_len(&narrow_film) <= 48,
        "{narrow_film}"
    );
    assert_eq!(narrow_film, "◆ 12 releases hidden · l show");

    let narrow_tv = lines::owned_show_banner(35, long_tv, 12).to_string();
    assert!(crate::formatting::cell_len(&narrow_tv) <= 35, "{narrow_tv}");
    assert_eq!(narrow_tv, "◆ 12 releases hidden · l show");
}
