use super::{Body, Control, ControlId, Controls, Dropdown, Focus, Input, View, render};
use crate::{
    models::{ProtocolFilter, Release, ReleaseProtocol, SortOrder},
    results::Suspicion,
    tui::{
        footer::{Action, Hint},
        lines::{self, Summary},
        presentation::{ERROR, MUTED, wrap_text},
        rows::RowModel,
        state::{ListingAnalysis, SearchOutcome, SearchRequest, TuiFilters},
        table_view::{GroupBadge, TableRow, TableView},
    },
};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use time::{UtcDateTime, macros::utc_datetime};

fn view<'a>(body: Body<'a>, hints: &'a [Hint<'a>]) -> View<'a> {
    View {
        splash: false,
        query: Input::default(),
        controls: None,
        dropdown: None,
        focus: Focus::Results,
        body,
        header: Line::raw("trova"),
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
            vec![fixture_release()],
            "1 exact listing; it does not pass the filters",
        ),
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
fn zero_result_screen_uses_singular_wording_for_single_hidden_match() {
    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    let paint = |term: &mut Terminal<TestBackend>,
                 request: &SearchRequest,
                 rows: &RowModel,
                 filters: &TuiFilters| {
        let pane = lines::zero_results_text(request, rows, filters);
        let view = view(Body::Pane(&pane), &[]);
        term.draw(|frame| {
            render(frame, &view);
        })
        .unwrap();
        (0..16)
            .map(|y| row(term.backend().buffer(), y))
            .collect::<Vec<_>>()
            .join("\n")
    };

    // Single release filtered out by seeder floor (no other-episode mismatch).
    let req = SearchRequest::new("Fixture Film", false, None, None);
    let mut rows = RowModel::new(20, true);
    let high_seed = TuiFilters::new(ProtocolFilter::Any, SortOrder::Seeders, 1000.into(), None);
    rows.derive(
        Some(SearchOutcome::new(
            req.clone(),
            vec![fixture_release()],
            None,
        )),
        &high_seed,
    );
    assert!(
        paint(&mut term, &req, &rows, &high_seed)
            .contains("1 returned by Prowlarr; it does not pass the filters")
    );

    // Single suspect release hidden.
    let mut archive = fixture_release();
    archive.title = "Fixture.Film.2024.1080p.WEB-DL.iso".into();
    let mut suspect_filters =
        TuiFilters::new(ProtocolFilter::Any, SortOrder::Quality, 0.into(), None);
    suspect_filters.effective.hide_suspect = true;
    rows.derive(
        Some(SearchOutcome::new(req.clone(), vec![archive], None)),
        &suspect_filters,
    );
    assert!(
        paint(&mut term, &req, &rows, &suspect_filters)
            .contains("1 match; it looks fake (unaired or archive) and is hidden")
    );

    // Single owned release hidden by library check.
    let root = tempfile::tempdir().unwrap();
    let movies = root.path().join("Movies");
    std::fs::create_dir_all(movies.join("Alpha Film (2024)")).unwrap();
    let mut owned = fixture_release();
    owned.title = "Alpha.Film.2024.1080p.WEB-DL-GRP".into();
    let mut owned_rows = RowModel::new(20, true);
    owned_rows.library = Some(std::sync::Arc::new(crate::library::LibraryScan::new(
        crate::library::LibraryIndex::scan(&movies),
        None,
    )));
    let mut owned_filters =
        TuiFilters::new(ProtocolFilter::Any, SortOrder::Quality, 0.into(), None);
    owned_filters.hide_in_library = true;
    owned_rows.derive(
        Some(SearchOutcome::new(req.clone(), vec![owned], None)),
        &owned_filters,
    );
    assert!(
        paint(&mut term, &req, &owned_rows, &owned_filters)
            .contains("1 match; it is already owned and hidden")
    );

    // Single wrong-season release hidden by season_only.
    let season_req = SearchRequest::new("Fixture Show S02", false, None, None);
    let mut season_release = fixture_release();
    season_release.title = "Fixture.Show.S01E01.1080p.WEB-DL-GRP".into();
    let mut season_filters =
        TuiFilters::new(ProtocolFilter::Any, SortOrder::Quality, 0.into(), None);
    season_filters.derive_automatic(&season_req);
    rows.derive(
        Some(SearchOutcome::new(
            season_req.clone(),
            vec![season_release],
            None,
        )),
        &season_filters,
    );
    assert!(
        paint(&mut term, &season_req, &rows, &season_filters)
            .contains("1 match; it is not season 2 — t shows every season")
    );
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
            label: "review row",
        },
    ];
    let mut term = Terminal::new(TestBackend::new(80, 25)).unwrap();
    let splash_pane = lines::splash_text(&lines::Splash {
        focus: Focus::Query,
        probe_error: None,
        indexer_count: Some(2),
        library: None,
        up_next: lines::UpNextCue::Off("TVmaze is disabled"),
        recent: &[],
        width: 78,
    });
    let mut splash = view(Body::Pane(&splash_pane), &[]);
    splash.splash = true;
    splash.focus = Focus::Query;
    splash.query.placeholder = "Search indexers — Enter runs it";
    term.draw(|frame| {
        render(frame, &splash);
    })
    .unwrap();
    assert!(row(term.backend().buffer(), 1).contains("/  Search indexers — Enter runs it"));
    let splash = term.backend().buffer();
    assert_eq!(row(splash, 3).trim_end(), " ██████████  ████████");
    assert_eq!(row(splash, 4).trim_end(), "     ██      ██      ██   trova");
    assert_eq!(
        row(splash, 5).trim_end(),
        "     ██      ████████     search prowlarr · pick releases · hand them back"
    );
    assert_eq!(row(splash, 6).trim_end(), "     ██      ██    ██");
    assert_eq!(row(splash, 7).trim_end(), "     ██      ██      ██");
    assert_eq!(
        row(splash, 9).trim(),
        "✓ prowlarr ok · 2 indexers · library scanning…"
    );
    // TestBackend skips the cell a wide glyph covers, so a stale splash
    // colour would survive under the results' wide title.
    term.clear().unwrap();

    let outcome = SearchOutcome::new(
        SearchRequest::new("Movie", false, None, None),
        vec![fixture_release()],
        None,
    );
    let listing = outcome.listings().next().unwrap();
    let release = listing.release.as_ref();
    let now = utc_datetime!(2026-10-17 12:00);
    let rows = [TableRow {
        release,
        analysis: &listing.analysis,
        position: 1,
        picked: true,
        grabbed: false,
        suspect: true,
        in_library: true,
        group: GroupBadge::Head {
            season: false,
            extras: false,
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
        sort_order: Some(SortOrder::Quality),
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
            packs: 0,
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
    assert!(row(buf, plan.summary.y).contains("1 of 3 shown · 2 versions folded · 1 owned"));
    assert!(row(buf, plan.body.y).contains("Res"));
    assert!(!row(buf, plan.body.y).contains("Res▼"));
    let result_y = plan.body.y + 1;
    assert!(
        row(buf, result_y).contains("▪◆ ▸3") && row(buf, result_y).contains("[2 versions picked]")
    );
    assert!(row(buf, result_y).contains("2160p"));
    assert!(buf[(5, result_y)].modifier.contains(Modifier::REVERSED));
    assert!(row(buf, plan.selection.y + 1).contains("▪ 1 picked · 5.00 GiB · 1 owned"));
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
    assert_eq!(row(buf, short.footer.y).trim(), "d review row │ q quit");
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
        analysis: &ListingAnalysis::new(&release.title),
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
            sort_order: Some(SortOrder::Seeders),
            show_protocol: false,
            show_library: false,
            library_pending: false,
            skeleton: false,
            settled: true,
            now: utc_datetime!(2026-10-17 12:00),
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
            Control::Select("torrent with an extended label".into()),
            Control::Select("quality".into()),
            Control::Select("all".into()),
            Control::Select("all".into()),
            Control::Input(Input {
                value: "5a界",
                cursor: "5a界".len(),
                selection: Some((1, "5a界".len())),
                invalid: true,
                ..Input::default()
            }),
            Control::Input(Input {
                placeholder: "none",
                ..Input::default()
            }),
            Control::Input(Input {
                placeholder: "contains",
                ..Input::default()
            }),
            Control::Checkbox {
                checked: true,
                label: "hide owned",
            },
            Control::Checkbox {
                checked: true,
                label: "English",
            },
            Control::Checkbox {
                checked: true,
                label: "hide suspect",
            },
        ],
        network_hint: true,
    };
    let mut view = view(Body::Pane(&pane), &hints);
    view.focus = Focus::Control(ControlId::MinSeeders);
    view.no_color = true;
    view.controls = Some(&fields);
    let mut term = Terminal::new(TestBackend::new(80, 16)).unwrap();
    term.draw(|frame| {
        render(frame, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    assert!(row(buf, 2).contains("SEARCH · pending changes · Enter re-runs network search"));
    assert!(row(buf, 3).contains("categories │movies"));
    assert!(row(buf, 3).contains("indexer │all indexers"));
    assert!(row(buf, 4).contains("REFINE · live on current results"));
    let grid = row(buf, 5);
    assert!(grid.contains("protocol │torrent wi… ▼│"), "{grid}");
    assert!(grid.contains("sort │quality"), "{grid}");
    assert!(row(buf, 6).contains("seed ≥ │5a界"));
    assert!(row(buf, 6).contains("size ≤ │none"));
    assert!(row(buf, 7).contains("title │contains"));
    assert!(row(buf, 7).contains("[x] hide owned"));
    assert!(row(buf, 7).contains("[x] English"));
    assert!(row(buf, 7).contains("[x] hide suspect"));
    // The three value columns line up across rows. The marker is visible
    // even without color and with part of the invalid input selected.
    let edges = |y: u16| {
        (0..buf.area.width)
            .filter(|&x| buf[(x, y)].symbol() == "│")
            .collect::<Vec<_>>()
    };
    assert_eq!(edges(5), edges(6));
    let seed_row = row(buf, 6);
    let seed_x = crate::formatting::cell_len(&seed_row[..seed_row.find("5a").unwrap()]) as u16;
    let label_x = crate::formatting::cell_len(&seed_row[..seed_row.find("seed ≥").unwrap()]) as u16;
    assert!(buf[(label_x, 6)].modifier.contains(Modifier::REVERSED));
    assert!(
        buf[(seed_x, 6)]
            .modifier
            .contains(Modifier::UNDERLINED | Modifier::REVERSED)
    );
    assert!(buf[(seed_x + 1, 6)].modifier.contains(Modifier::UNDERLINED));
    assert!(!buf[(seed_x + 1, 6)].modifier.contains(Modifier::REVERSED));
    let options = ["torrent".into(), "any".into(), "usenet".into()];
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
    assert!(row(buf, 8).contains("any"), "{}", row(buf, 8));
    assert!(buf[(3, 8)].modifier.contains(Modifier::REVERSED));
    assert_eq!(row(buf, 15).trim(), "esc close");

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
    assert_eq!(narrow_film, "◆ 12 owned releases hidden · l show");

    let narrow_tv = lines::owned_show_banner(35, long_tv, 12).to_string();
    assert!(crate::formatting::cell_len(&narrow_tv) <= 35, "{narrow_tv}");
    assert_eq!(narrow_tv, "◆ 12 owned releases hidden · l show");
}

#[test]
fn cursor_row_preserves_semantic_foreground_colors_and_unifies_seeder_tiers() {
    let mut strong = fixture_release();
    strong.title = "Film 2024 1080p WEB-DL".into();
    strong.seeders = Some(150u64.into());
    strong.size_bytes = Some((2u64 << 30).into());
    let mut cam = fixture_release();
    cam.title = "Film 2024 HDCAM".into();
    cam.seeders = Some(5u64.into());
    cam.size_bytes = Some((1u64 << 30).into());
    let table_rows = [
        TableRow {
            release: &strong,
            analysis: &ListingAnalysis::new(&strong.title),
            position: 1,
            picked: false,
            grabbed: false,
            suspect: false,
            in_library: true,
            group: GroupBadge::None,
        },
        TableRow {
            release: &cam,
            analysis: &ListingAnalysis::new(&cam.title),
            position: 2,
            picked: false,
            grabbed: false,
            suspect: true,
            in_library: false,
            group: GroupBadge::None,
        },
    ];
    let prepared = TableView {
        rows: &table_rows,
        now: UtcDateTime::now(),
        show_protocol: false,
        show_library: true,
        library_pending: false,
        settled: true,
        skeleton: false,
        sort_order: Some(SortOrder::Seeders),
    }
    .prepare(80);
    let hints = [];
    let mut view = view(
        Body::Table {
            table: &prepared,
            cursor: Some(0),
            offset: 0,
        },
        &hints,
    );
    view.focus = Focus::Results;
    view.no_color = false;
    let mut term = Terminal::new(TestBackend::new(80, 12)).unwrap();
    let mut plan = None;
    term.draw(|frame| {
        plan = Some(render(frame, &view));
    })
    .unwrap();
    let plan = plan.unwrap();
    let buf = term.backend().buffer();
    let y0 = plan.body.y + 1;
    let line0 = row(buf, y0);
    // Focused cursor row uses DarkGray background while preserving ◆ Yellow and strong seeders Green.
    let col_of = |line: &str, needle: &str| {
        crate::formatting::cell_len(&line[..line.find(needle).unwrap()]) as u16
    };
    let lib_x = col_of(&line0, "◆");
    assert_eq!(buf[(lib_x, y0)].bg, Color::DarkGray);
    assert_eq!(buf[(lib_x, y0)].fg, Color::Yellow);
    let seed_x = col_of(&line0, "150");
    assert_eq!(buf[(seed_x, y0)].bg, Color::DarkGray);
    assert_eq!(buf[(seed_x, y0)].fg, Color::Green);

    // Move cursor to row 1 (CAM + weak seeders 5): CAM stays Red, weak seeders stay Yellow (same as details!).
    view.body = Body::Table {
        table: &prepared,
        cursor: Some(1),
        offset: 0,
    };
    term.draw(|frame| {
        render(frame, &view);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let y1 = plan.body.y + 2;
    let line1 = row(buf, y1);
    let cam_x = col_of(&line1, "CAM");
    assert_eq!(buf[(cam_x, y1)].bg, Color::DarkGray);
    assert_eq!(buf[(cam_x, y1)].fg, Color::Red);
    let weak_x = crate::formatting::cell_len(&line1[..line1.rfind(" 5 ").unwrap()]) as u16 + 1;
    assert_eq!(buf[(weak_x, y1)].bg, Color::DarkGray);
    assert_eq!(buf[(weak_x, y1)].fg, Color::Yellow);
}

#[test]
fn details_hide_unknown_audio_languages_but_keep_subtitles_and_named_audio() {
    let mut unnamed_only = fixture_release();
    unnamed_only.title = "Film 2024 1080p DUAL WEB-DL".into();
    let lines_unnamed = lines::details_text(&unnamed_only, None, None, 80, UtcDateTime::now());
    let text_unnamed: String = lines_unnamed.iter().map(ToString::to_string).collect();
    assert!(!text_unnamed.contains("audio languages"), "{text_unnamed}");

    let mut subs_only = fixture_release();
    subs_only.title = "Film 2024 1080p ENG SUBS WEB-DL".into();
    let lines_subs = lines::details_text(&subs_only, None, None, 80, UtcDateTime::now());
    let text_subs: String = lines_subs.iter().map(ToString::to_string).collect();
    assert!(!text_subs.contains("audio languages"), "{text_subs}");
    assert!(text_subs.contains("subtitles: English"), "{text_subs}");

    let mut named_audio = fixture_release();
    named_audio.title = "Film 2024 1080p ENGLISH WEB-DL".into();
    let lines_named = lines::details_text(&named_audio, None, None, 80, UtcDateTime::now());
    let text_named: String = lines_named.iter().map(ToString::to_string).collect();
    assert!(
        text_named.contains("audio languages: English"),
        "{text_named}"
    );
}

#[test]
fn folded_rows_are_not_exclusions_even_when_reasons_overflow() {
    let reasons = ["174 under 5 seeders", "100 duplicates", "18 foreign"].map(String::from);
    for width in [80, 205] {
        let line = lines::summary_line(
            width,
            Summary {
                visible: 253,
                received: 589,
                folded: 44,
                packs: 0,
                reasons: &reasons,
                in_library: 0,
                suspects: 0,
                airdates_failed: false,
            },
        );
        let text = line.to_string();
        assert!(line.width() <= width - 2);
        assert!(
            text.starts_with("253 of 589 shown · 44 versions folded │ 292 excluded"),
            "{text}"
        );
        if width == 205 {
            assert!(
                text.ends_with("174 under 5 seeders · 100 duplicates · 18 foreign"),
                "{text}"
            );
        } else {
            assert!(text.ends_with('…'), "{text}");
        }
    }
}

#[test]
fn mixed_folds_fall_back_to_a_total_before_losing_exclusions() {
    let render = |width| {
        lines::summary_line(
            width,
            Summary {
                visible: 221,
                received: 1043,
                folded: 445,
                packs: 200,
                reasons: &[],
                in_library: 0,
                suspects: 0,
                airdates_failed: false,
            },
        )
        .to_string()
    };
    let narrow = render(60);
    assert!(
        narrow.contains("445 folded") && narrow.contains("377 excluded"),
        "{narrow}"
    );
    let wide = render(160);
    assert!(
        wide.contains("200 packs folded") && wide.contains("245 versions folded"),
        "{wide}"
    );
}

#[test]
fn summary_uses_singular_for_one_folded_encode() {
    let one = lines::summary_line(
        80,
        Summary {
            visible: 1,
            received: 2,
            folded: 1,
            packs: 0,
            reasons: &[],
            in_library: 0,
            suspects: 0,
            airdates_failed: false,
        },
    )
    .to_string();
    assert!(one.contains("1 version folded"), "{one}");
    let two = lines::summary_line(
        80,
        Summary {
            visible: 1,
            received: 3,
            folded: 2,
            packs: 0,
            reasons: &[],
            in_library: 0,
            suspects: 0,
            airdates_failed: false,
        },
    )
    .to_string();
    assert!(two.contains("2 versions folded"), "{two}");
}

#[test]
fn short_filter_pane_scrolls_to_keep_focused_title_and_checkboxes_visible() {
    let pane = [Line::raw("body")];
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
            Control::Select("torrent".into()),
            Control::Select("seeders".into()),
            Control::Select("all".into()),
            Control::Select("all".into()),
            Control::Input(Input {
                value: "5",
                ..Input::default()
            }),
            Control::Input(Input {
                placeholder: "none",
                ..Input::default()
            }),
            Control::Input(Input {
                value: "dune",
                cursor: 4,
                ..Input::default()
            }),
            Control::Checkbox {
                checked: true,
                label: "hide owned",
            },
            Control::Checkbox {
                checked: true,
                label: "English",
            },
            Control::Checkbox {
                checked: false,
                label: "hide suspect",
            },
        ],
        network_hint: false,
    };
    let mut term = Terminal::new(TestBackend::new(80, 8)).unwrap();
    for (focus, expected) in [
        (Focus::Control(ControlId::TitleContains), "title │dune"),
        (Focus::Control(ControlId::HideLibrary), "[x] hide owned"),
        (Focus::Control(ControlId::EnglishOnly), "[x] English"),
        (Focus::Control(ControlId::HideSuspect), "[ ] hide suspect"),
        (Focus::Control(ControlId::Categories), "categories │movies"),
    ] {
        let mut v = view(Body::Pane(&pane), &hints);
        v.focus = focus;
        v.controls = Some(&fields);
        term.draw(|frame| {
            render(frame, &v);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let screen: Vec<_> = (0..8).map(|y| row(buf, y)).collect();
        assert!(
            screen.iter().any(|line| line.contains(expected)),
            "focus {focus:?} must keep {expected:?} visible at 80x8:\n{screen:?}"
        );
        // Active focus bar must be painted in Magenta on screen.
        let has_focus_bar = (2..7)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .any(|(x, y)| buf[(x, y)].fg == Color::Magenta && buf[(x, y)].symbol() == "│");
        assert!(
            has_focus_bar,
            "focus {focus:?} missing visible focus bar at 80x8:\n{screen:?}"
        );
    }
}
