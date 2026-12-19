mod tui_harness;

use crossterm::event::KeyCode;
use find_torrent::{formatting::cell_len, models::ProtocolFilter, titles::KindFilter};
use ratatui::style::{Color, Modifier};
use tui_harness::{
    TuiDriver, fixtures,
    server::{FakeProwlarr, Gate},
};

fn header(screen: &str) -> &str {
    screen
        .lines()
        .find(|line| line.contains("Title") && line.contains("Seed") && line.contains("Size"))
        .unwrap_or_else(|| panic!("no results header:\n{screen}"))
}

fn assert_bounded(tui: &mut TuiDriver, width: u16, height: u16) {
    let buffer = tui.buffer();
    assert_eq!((buffer.area.width, buffer.area.height), (width, height));
    for y in 0..height {
        let right = buffer[(width - 1, y)].symbol();
        assert!(
            cell_len(right) <= 1,
            "wide glyph starts on the last cell at row {y}"
        );
    }
    assert!(
        (0..width).any(|x| buffer[(x, height - 1)].symbol() != " "),
        "footer abandoned its last row"
    );
}

#[tokio::test]
async fn results_distinguish_local_filtering_from_network_search_and_review() {
    let server = FakeProwlarr::start().await;
    for no_color in [false, true] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("movie")
            .categories(&[2000, 2040])
            .no_color(no_color)
            .size(206, 24)
            .build();
        let screen = tui.wait_loaded().await;
        let initial = server.raw_search_calls();
        assert!(screen.contains("Search: Movies, cat 2040"), "{screen}");
        assert!(!screen.lines().next().unwrap().contains("sort "));
        let footer = tui.footer();
        assert!(
            footer.contains("Space pick  a pick all  d review row"),
            "{footer}"
        );
        assert!(
            footer.contains("│ / search") && footer.matches('│').count() == 2,
            "{footer}"
        );
        assert!(!footer.contains("p protocol") && !footer.contains("s sort"));
        let key = cell_len(footer.split_once("Space").unwrap().0) as u16;
        assert!(tui.cell(key, 23).modifier.contains(Modifier::BOLD));
        assert_ne!(tui.cell(key + 6, 23).fg, Color::DarkGray);
        let chip = screen.lines().nth(2).unwrap();
        let key = cell_len(chip.split_once("p torrent").unwrap().0) as u16;
        assert!(tui.cell(key, 2).modifier.contains(Modifier::BOLD));
        assert!(!tui.cell(key + 2, 2).modifier.contains(Modifier::BOLD));
        if !no_color {
            assert_eq!(tui.cell(key, 2).fg, Color::Magenta);
        }
        for width in [206, 120, 80] {
            tui.resize(width, 24);
            let screen = tui.paint();
            let query = screen.lines().nth(1).unwrap();
            assert!(
                query.contains("/ Search indexers:")
                    && query.contains("movie")
                    && query.contains("Ctrl+F Filter these results"),
                "{screen}"
            );
            assert_bounded(&mut tui, width, 24);
        }
        tui.press_ctrl('f');
        tui.paste("Flagged");
        let filtered = tui.paint();
        assert!(
            filtered.contains("Filtering results live") && filtered.contains("1 of 5"),
            "{filtered}"
        );
        assert!(!filtered.contains("Ctrl+F Filter") && !filtered.contains("p torrent"));
        tui.press(KeyCode::Esc);
        tui.press_char(' ');
        assert!(tui.footer().contains("d review 1"));
        tui.resize(160, 24);
        assert!(tui.footer().contains("d review 1 pick"));
        tui.press_char('d');
        assert!(tui.paint().contains("Grab 1 release?"));
        tui.press_char('n');
        tui.press_char('/');
        let editing = tui.paint();
        assert!(editing.contains("Search indexers:") && !editing.contains("Ctrl+F Filter"));
        assert!(tui.footer().contains("Enter search"));
        assert_eq!(server.raw_search_calls(), initial);
        assert!(server.posts().is_empty());
    }
}

#[tokio::test]
async fn responsive_headers_keep_their_columns_when_sorting() {
    let server = FakeProwlarr::start().await;
    for no_color in [false, true] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("rich")
            .no_color(no_color)
            .size(120, 34)
            .build();
        tui.wait_loaded().await;
        let outbound = server.raw_search_calls();
        for width in [60, 72, 80, 99, 100, 110, 119, 120, 121, 130, 160, 190, 240] {
            tui.resize(width, 34);
            let screen = tui.paint();
            let columns = header(&screen);
            assert_eq!(
                columns.contains("Indexer"),
                width >= 100,
                "{width}: {columns}"
            );
            assert_eq!(
                columns.contains("Leech"),
                width >= 100,
                "{width}: {columns}"
            );
            assert_eq!(columns.contains("Age"), width >= 72, "{width}: {columns}");
            assert_eq!(
                columns.contains("Quality"),
                width >= 120,
                "{width}: {columns}"
            );
            assert_eq!(columns.contains("Res"), width < 120, "{width}: {columns}");
            assert!(screen.contains("s quality"), "{width}: {screen}");
            assert!(!columns.contains("Res▼"), "{width}: {columns}");
            assert_eq!(columns.contains("Quality▼"), width >= 120, "{columns}");
            let clean = |line: &str| {
                line.replace(['▼', '▲'], " ")
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            tui.press_char('s');
            let sorted = tui.paint();
            assert_eq!(clean(header(&sorted)), clean(columns), "{width}");
            assert!(sorted.contains("s seeders") && header(&sorted).contains("Seed▼"));
            tui.press_char('0');
            assert_bounded(&mut tui, width, 34);
        }
        assert_eq!(
            server.raw_search_calls(),
            outbound,
            "resize and sort are local"
        );
    }
}

#[tokio::test]
async fn shared_titles_keep_their_identity_and_encode_evidence_in_short_results() {
    let server = FakeProwlarr::start().await;
    for (name, markers, category) in [
        ("Shared.Movie", ["2023", "2024"], 2000),
        ("Shared.Movie", ["2024", "2024"], 2000),
        ("Fixture.Show.2024", ["S01E01", "S01E02"], 5000),
    ] {
        let releases: Vec<_> = markers
            .into_iter()
            .zip(["1080p.WEB-DL.x264-ONE", "2160p.BluRay.HEVC-TWO"])
            .map(|(marker, tail)| {
                serde_json::json!({
                    "title": format!("\u{200b}{name}.{marker}.{tail}"),
                    "guid": tail,
                    "indexerId": 1,
                    "seeders": 32,
                    "protocol": "torrent",
                })
            })
            .collect();
        server
            .lock()
            .search_payloads
            .insert("1".into(), releases.into());
        for no_color in [false, true] {
            let mut tui = TuiDriver::builder(&server.url)
                .query("fixture")
                .categories(&[category])
                .indexer("The Pirate Bay")
                .no_color(no_color)
                .size(80, 16)
                .build();
            tui.wait_loaded().await;
            for width in [80, 100, 120, 160] {
                tui.resize(width, 16);
                let screen = tui.paint();
                assert!(!screen.contains('\u{200b}'), "{screen}");
                let heading = screen.lines().next().unwrap();
                assert!(
                    !heading.contains(&format!("({category})"))
                        && heading.contains(if category == 2000 { "Movies" } else { "TV" })
                        && heading.contains("indexer The Pirate Bay"),
                    "{screen}"
                );
                if markers[0] == markers[1] {
                    assert!(screen.contains("▾2") && screen.contains('↳'), "{screen}");
                }
                for (marker, group, source, resolution) in [
                    (markers[0], "-ONE", "WEB-DL", "1080p"),
                    (markers[1], "-TWO", "BluRay", "2160p"),
                ] {
                    let row = screen
                        .lines()
                        .find(|line| line.contains(group))
                        .unwrap_or_else(|| panic!("{screen}"));
                    assert!(row.contains(&format!("{name}.{marker}")), "{screen}");
                    for value in [marker, source, resolution] {
                        assert_eq!(row.matches(value).count(), 1, "{value}: {screen}");
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn closed_filters_show_live_defaults_and_signal_overflow_without_cutting_chips() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("Severance S02")
        .default_hide_in_library()
        .no_color(true)
        .size(80, 16)
        .build();
    tui.wait_loaded().await;
    for width in [80, 100, 120, 160] {
        tui.resize(width, 16);
        let screen = tui.paint();
        for label in [
            "s quality",
            "p torrent",
            "seed ≥ 5",
            "English",
            "season 2",
            "packs",
        ] {
            assert!(screen.contains(label), "{label}: {screen}");
        }
        if width == 80 {
            assert!(screen.contains("f +2"), "{screen}");
        } else {
            assert!(
                screen.contains("x hide suspect") && screen.contains("l hide owned"),
                "{screen}"
            );
        }
    }
    let frame = tui.paint();
    let y = frame
        .lines()
        .position(|row| row.contains("p torrent"))
        .unwrap();
    assert!(
        frame
            .lines()
            .nth(y)
            .unwrap()
            .trim_start()
            .starts_with("Filters: ")
    );
    let buffer = tui.buffer();
    assert!(
        (0..buffer.area.width)
            .all(|x| !buffer[(x, y as u16)].modifier.contains(Modifier::REVERSED))
    );
    tui.resize(80, 16);
    tui.press_char('p');
    assert!(tui.paint().contains("s newest"));
    tui.press_char('v');
    tui.press_char('e');
    let screen = tui.paint();
    let chips = screen
        .lines()
        .find(|line| line.contains("seed ≥ 5"))
        .unwrap();
    assert!(
        chips.contains("2160p") && chips.contains("showing foreign"),
        "{screen}"
    );
    assert!(chips.contains("f +"), "{screen}");
    tui.press_char('p');
    let screen = tui.paint();
    assert!(
        screen.contains("usenet") && !screen.contains("seed ≥"),
        "{screen}"
    );
}

#[tokio::test]
async fn rich_details_preserve_metadata_and_table_sizes_stay_compact() {
    let server = FakeProwlarr::start().await;
    for no_color in [false, true] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("rich")
            .no_color(no_color)
            .size(120, 40)
            .build();
        tui.wait_loaded().await;
        for width in [80, 120] {
            tui.resize(width, 40);
            let table = tui.paint();
            assert!(table.contains("18.6G"), "{table}");
            assert!(!table.contains("GiB"), "{table}");
            tui.press(KeyCode::Enter);
            let details = tui.paint();
            for token in [
                "DDP5.1.Atmos",
                "2160p WEB-DL DV HDR HEVC Atmos",
                "RRRR",
                "18.63 GiB",
                "1,234 leechers",
                "published 2024-01-02",
                "Movies",
                "3 files",
            ] {
                assert!(
                    details.contains(token),
                    "{width}: missing {token:?}\n{details}"
                );
            }
            tui.press(KeyCode::Esc);
            assert!(!tui.paint().contains("RRRR"));
        }
    }
}

#[tokio::test]
async fn colour_and_monochrome_keep_resolution_and_cursor_readable() {
    let server = FakeProwlarr::start().await;
    for no_color in [false, true] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("rich")
            .no_color(no_color)
            .size(110, 34)
            .build();
        tui.wait_loaded().await;
        let lines = tui.lines();
        let y = lines
            .iter()
            .position(|line| line.contains("Rich.Film") && line.contains("2160p"))
            .unwrap();
        let x = cell_len(lines[y].split("2160p").next().unwrap());
        let res = tui.cell(x as u16, y as u16);
        assert_eq!(res.symbol(), "2");
        if no_color {
            assert!(res.modifier.contains(Modifier::BOLD | Modifier::REVERSED));
            assert_eq!(res.fg, Color::Reset);
            assert_eq!(res.bg, Color::Reset);
        } else {
            assert!(res.modifier.contains(Modifier::BOLD));
            assert_eq!(res.fg, Color::Cyan);
            assert_eq!(res.bg, Color::DarkGray);
        }
        tui.press_char('j');
        let res = tui.cell(x as u16, y as u16);
        assert_eq!(res.symbol(), "2");
        assert!(res.modifier.contains(Modifier::BOLD));
        assert!(!res.modifier.contains(Modifier::REVERSED));
        assert_eq!(res.bg, Color::Reset);
        assert_eq!(res.fg, if no_color { Color::Reset } else { Color::Cyan });
        if no_color {
            assert!(
                tui.buffer()
                    .content()
                    .iter()
                    .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset)
            );
        }
    }
}

#[tokio::test]
async fn the_narrow_title_cuts_the_middle_without_losing_the_ebook_suffix() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("longtitle")
        .protocol(ProtocolFilter::Any)
        .size(80, 30)
        .build();
    let screen = tui.wait_loaded().await;
    let title = screen.lines().find(|row| row.contains("Fritchey")).unwrap();
    let column = header(&screen).find("Res").unwrap();
    let end = title.char_indices().nth(column).unwrap().0;
    let text = title[..end].trim_end();
    assert_eq!(text.matches('…').count(), 1, "{title}");
    assert!(text.ends_with("eBook"), "{title}");
}

#[tokio::test]
async fn tall_details_scroll_under_a_steady_footer_then_restore_the_cursor() {
    let server = FakeProwlarr::start().await;
    let mut rich = fixtures::rich_release();
    rich["indexerId"] = serde_json::json!(1);
    rich["infoHash"] = serde_json::json!("界".repeat(120) + "HASH-END");
    let title = format!(
        "Rich.Film.2024.2160p.WEB-DL.{}-GRP",
        "VeryLongSubtitle.".repeat(110)
    );
    rich["title"] = serde_json::json!(title);
    server
        .lock()
        .search_payloads
        .insert("1".to_owned(), serde_json::json!([rich]));
    for no_color in [false, true] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("rich")
            .indexer("The Pirate Bay")
            .no_color(no_color)
            .size(80, 24)
            .build();
        tui.wait_loaded().await;
        tui.press(KeyCode::Enter);
        assert!(!tui.paint().contains("HASH-END"));
        let footer = tui.footer();
        for hint in [
            "↑↓ move",
            "Space pick",
            "d review",
            "/ search",
            "Tab details",
            "Ctrl+G/Esc back",
        ] {
            assert!(footer.contains(hint), "missing {hint}: {footer}");
        }
        tui.press(KeyCode::Tab);
        tui.press(KeyCode::End);
        assert!(tui.paint().contains("HASH-END"));
        for height in [8, 11, 12, 13, 14, 15, 20, 24, 30, 40, 50] {
            for width in [80, 120] {
                tui.resize(width, height);
                assert_bounded(&mut tui, width, height);
            }
        }
        assert!(tui.paint().contains("HASH-END"));
        tui.press(KeyCode::Esc);
        tui.press(KeyCode::Esc);
        assert!(!tui.paint().contains("HASH-END"));
        // Check the release itself, not a reverse-video chip elsewhere.
        let y = tui
            .lines()
            .iter()
            .position(|line| line.contains("Rich.Film"))
            .unwrap();
        let cursor = tui.cell(4, y as u16);
        if no_color {
            assert!(cursor.modifier.contains(Modifier::REVERSED));
        } else {
            assert_eq!(cursor.bg, Color::DarkGray);
        }
    }
}

fn assert_dialog(tui: &mut TuiDriver, width: u16, expected: usize, text: &str) {
    let screen = tui.paint();
    assert!(screen.contains(text), "{screen}");
    let edge = screen
        .lines()
        .find(|line| line.contains('╭') && line.contains('╮'))
        .unwrap_or_else(|| panic!("no modal border for {text}:\n{screen}"));
    let (before, border) = edge.split_once('╭').unwrap();
    let (inner, _) = border.split_once('╮').unwrap();
    assert_eq!(cell_len(inner) + 2, expected, "{edge}");
    assert_eq!(
        cell_len(before),
        (usize::from(width) - expected) / 2,
        "{edge}"
    );
}

#[tokio::test]
async fn modal_widths_follow_resize_without_restarting_the_workflow() {
    let server = FakeProwlarr::start().await;
    let gate = Gate::new();
    server.lock().grab_gate = Some(gate.clone());
    let root = tempfile::tempdir().unwrap();
    fixtures::make_design_library(root.path());
    let mut tui = TuiDriver::builder(&server.url)
        .query("grabbable")
        .library_root(root.path())
        .tvmaze(server.tvmaze_url())
        .size(120, 40)
        .build();
    tui.wait_loaded().await;
    tui.press_char('a');
    tui.press_char('d');
    for width in [120, 80, 60, 120] {
        tui.resize(width, 40);
        assert_dialog(
            &mut tui,
            width,
            if width < 120 {
                usize::from(width) - 2
            } else {
                96
            },
            "Grab 2 releases?",
        );
    }
    assert!(server.posts().is_empty());
    tui.press_char('y');
    tui.until("request in flight", |screen| screen.contains("sending"))
        .await;
    for width in [120, 80, 120] {
        tui.resize(width, 40);
        assert_dialog(
            &mut tui,
            width,
            if width < 120 { 78 } else { 96 },
            "Grabbing…",
        );
    }
    tui.press(KeyCode::Esc);
    gate.release();
    tui.until("completed batch", |screen| screen.contains("2 grabbed"))
        .await;
    tui.press_char('D');
    for width in [120, 80, 120] {
        tui.resize(width, 40);
        assert_dialog(
            &mut tui,
            width,
            if width < 120 { 78 } else { 96 },
            "2 grabbed",
        );
    }
    tui.press(KeyCode::Esc);
    for (key, text) in [(false, "Keyboard shortcuts"), (true, "Up Next")] {
        if key {
            tui.press_ctrl('n');
        } else {
            tui.press_char('?');
        }
        for width in [120, 80, 120] {
            tui.resize(width, 40);
            let expected = if key {
                (usize::from(width) * 96 / 100).min(96)
            } else {
                usize::from(width) * 4 / 5
            };
            assert_dialog(&mut tui, width, expected, text);
        }
        tui.press(KeyCode::Esc);
    }
    assert_eq!(server.posts().len(), 2);
}

#[tokio::test]
async fn dune_title_vectors_keep_years_services_and_release_groups() {
    let server = FakeProwlarr::start().await;
    let root = tempfile::tempdir().unwrap();
    fixtures::make_design_library(root.path());
    // Send each representative encode alone so grouping doesn't obscure the title cut.
    let releases = fixtures::dune_releases();
    for (query, release, narrow, wide) in [
        (
            "dune",
            &releases[3],
            "Dune.Part.Two.2024.BluRay.REMUX.DV.HDR-FraMeSToR",
            "Dune.Part.Two.2024-FraMeSToR",
        ),
        (
            "dune",
            &releases[0],
            "Dune.Part.Two.2024.WEB-DL…DV.HDR.H.265-FLUX",
            "Dune.Part.Two.2024-FLUX",
        ),
        (
            "dune",
            &releases[4],
            "Dune.2021.HMAX.WEB-DL.DDP5.1.Atmos.HDR.HEVC-CMRG",
            "Dune.2021.HMAX-CMRG",
        ),
        (
            "dune",
            &releases[10],
            "Dune.Part.Two.2024.AMZN.WEB-DL.DDP5.1.H.264-FLUX",
            "Dune.Part.Two.2024.AMZN-FLUX",
        ),
        (
            "dune",
            &releases[9],
            "Dune.Part.Two.2024.MULTi.WEB.H264-FW",
            "Dune.Part.Two.2024.MULTi-FW",
        ),
        (
            "dune",
            &releases[1],
            "Dune.Part.Two.2024.WEBRip.x265.10bit…-[YTS.MX]",
            "Dune.Part.Two.2024.10bit-[YTS.MX]",
        ),
        (
            "dune",
            &releases[2],
            "Dune Part Two (2024) BluRay x264…-FGT",
            "Dune Part Two (2024)-FGT",
        ),
        (
            "dune",
            &releases[7],
            "Dune.2021.BluRay.x264.DTS-HD.MA.7.1-SWTYBLZ",
            "Dune.2021-SWTYBLZ",
        ),
        (
            "dune",
            &releases[6],
            "Dune Part Two 2024 WEB-DL HEVC x265 5.1 BONE",
            "Dune Part Two 2024 BONE",
        ),
        (
            "dune",
            &releases[5],
            "Dune.Part.Two.2024.WEBRip.x264.AAC-[YTS.MX]",
            "Dune.Part.Two.2024-[YTS.MX]",
        ),
        (
            "dune",
            &releases[8],
            "Dune Part Two 2024 c1nem4 x264-SUNSCREEN",
            "Dune Part Two 2024 c1nem4-SUNSCREEN",
        ),
    ] {
        let mut release = release.clone();
        release["indexerId"] = serde_json::json!(1);
        server
            .lock()
            .search_payloads
            .insert("1".to_owned(), serde_json::json!([release]));
        let mut tui = TuiDriver::builder(&server.url)
            .query(query)
            .indexer("The Pirate Bay")
            .library_root(root.path())
            .size(80, 34)
            .build();
        tui.wait_loaded().await;
        for (width, expected) in [(80, narrow), (120, wide)] {
            tui.resize(width, 34);
            let screen = tui.paint();
            let first = header(&screen);
            let row = screen
                .lines()
                .skip_while(|&line| line != first)
                .nth(1)
                .unwrap();
            let from = cell_len(first.split("Title").next().unwrap());
            let to = cell_len(
                first
                    .split(if width == 80 { "Res" } else { "Quality" })
                    .next()
                    .unwrap(),
            );
            let title: String = row.chars().skip(from).take(to - from).collect();
            assert_eq!(title.trim(), expected, "{query}, {width}: {row}");
        }
    }
}

#[tokio::test]
async fn narrow_severance_keeps_protected_pack_title_tokens() {
    let server = FakeProwlarr::start().await;
    let root = tempfile::tempdir().unwrap();
    fixtures::make_design_library(root.path());
    let mut tui = TuiDriver::builder(&server.url)
        .query("Severance S02")
        .kind(KindFilter::All)
        .library_root(root.path())
        .size(80, 34)
        .build();
    tui.wait_loaded().await;
    tui.press_char('t');
    let screen = tui.paint();
    let pack = screen
        .lines()
        .find(|row| row.contains("COMPLETE"))
        .unwrap_or_else(|| panic!("missing pack:\n{screen}"));
    // The raw release carries all four protected tokens. Narrow mode has
    // Res, not Quality, so none may disappear from the listing's title.
    for token in ["ATVP", "WEB-DL", "DV", "HDR"] {
        assert!(
            pack.contains(token),
            "protected token {token} lost from {pack}"
        );
    }
}

#[tokio::test]
async fn filter_grid_places_twelve_tab_stops_and_retains_drafts_on_resize() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("rich")
        .size(80, 34)
        .build();
    tui.wait_loaded().await;
    let requests = server.raw_search_calls();
    tui.press_char('f');
    let labels = [
        ("categories", true),
        ("indexer", true),
        ("protocol", true),
        ("sort", true),
        ("kind", true),
        ("res", true),
        ("seed ≥", true),
        ("size ≤", true),
        ("title", true),
        ("[ ] hide owned", false),
        ("[x] English", false),
        ("[x] hide suspect", false),
    ];
    tui.paste("movies");
    for (label, outside_label) in labels {
        let lines = tui.lines();
        let buffer = tui.buffer();
        let accents: Vec<_> = (2..9)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .filter(|&(x, y)| buffer[(x, y)].fg == Color::Magenta && buffer[(x, y)].symbol() == "│")
            .collect();
        assert_eq!(accents.len(), 1, "focus stop: {label}\n{lines:?}");
        let (x, y) = accents[0];
        let row = &lines[usize::from(y)];
        if outside_label {
            let left: String = row.chars().take(usize::from(x)).collect();
            assert!(left.trim_end().ends_with(label), "{label}: {row}");
        } else {
            let right: String = row.chars().skip(usize::from(x + 1)).collect();
            assert!(right.starts_with(label), "{label}: {row}");
        }
        tui.press(KeyCode::Tab);
    }
    tui.press_ctrl('f');
    tui.type_text("Rich");
    for (width, height) in [(60, 12), (79, 24), (80, 24), (100, 30), (120, 40), (80, 24)] {
        tui.resize(width, height);
        assert_bounded(&mut tui, width, height);
        assert!(tui.paint().contains("movies"));
        assert!(tui.paint().contains("Rich"));
        assert_eq!(
            tui.paint().contains("below the 80-column floor"),
            width < 80
        );
    }
    assert_eq!(server.raw_search_calls(), requests);
}

#[tokio::test]
async fn age_cells_keep_their_right_gutter_across_sort_and_height_changes() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("ages")
        .size(120, 34)
        .build();
    tui.wait_loaded().await;
    for width in [72, 80, 100, 120, 190] {
        tui.resize(width, 34);
        for _ in 0..3 {
            let screen = tui.paint();
            let h = header(&screen);
            let rows: Vec<_> = screen
                .lines()
                .skip_while(|line| *line != h)
                .skip(1)
                .take(5)
                .collect();
            let ages: Vec<_> = rows
                .iter()
                .filter_map(|line| line.split_whitespace().last())
                .collect();
            assert!(ages.contains(&"11mo") && ages.contains(&"23mo"), "{screen}");
            assert!(ages.iter().all(|age| cell_len(age) <= 4), "{ages:?}");
            let col = tui.lines().iter().position(|row| row == h).unwrap() as u16;
            let buffer = tui.buffer();
            assert!((col..=col + 5).all(|y| buffer[(width - 1, y)].symbol() == " "));
            tui.press_char('s');
        }
    }
}

#[tokio::test]
async fn query_edit_caret_and_result_cursor_survive_resize() {
    let server = FakeProwlarr::start().await;
    // An automatic cap can remove the second result entirely at 60×12.
    // Keep the result in the table's scrollable list to test cursor identity.
    let mut tui = TuiDriver::builder(&server.url)
        .query("rich")
        .show(4)
        .size(120, 30)
        .build();
    tui.wait_loaded().await;
    let calls = server.raw_search_calls();
    tui.press_char('j');
    let listing = tui
        .lines()
        .iter()
        .position(|row| row.contains("Flagged.Film"))
        .unwrap() as u16;
    assert!(
        tui.cell(4, listing).bg == Color::DarkGray,
        "before resizing: {}",
        tui.paint()
    );
    tui.press_char('/');
    tui.type_text("draft beta");
    tui.press(KeyCode::Left);
    tui.press(KeyCode::Left);
    for (width, height) in [(80, 13), (60, 12), (120, 30)] {
        tui.resize(width, height);
        assert_bounded(&mut tui, width, height);
        assert!(tui.lines()[1].contains("draft beta"));
        assert!(tui.footer().contains("Enter search"));
        // With only one visible row, a retained cursor can be offscreen
        // while the editor owns focus. The details after leaving it prove
        // which listing the cursor still identifies.
        if width >= 80 {
            let listing = tui
                .lines()
                .iter()
                .position(|row| row.contains("Flagged.Film"))
                .unwrap_or_else(|| {
                    panic!(
                        "{width}x{height}: second listing disappeared\n{}",
                        tui.paint()
                    )
                }) as u16;
            assert!(
                tui.cell(4, listing).modifier.contains(Modifier::BOLD),
                "lost cursor at {width}x{height}: {}",
                tui.paint()
            );
        }
    }
    tui.press_char('!');
    assert!(tui.lines()[1].contains("draft be!ta"));
    tui.press(KeyCode::Esc);
    tui.press(KeyCode::Enter);
    let screen = tui.paint();
    assert!(screen.contains("infohash  AAAA"), "{screen}");
    assert_eq!(server.raw_search_calls(), calls);
}

#[tokio::test]
async fn wide_quality_and_indexer_cells_use_the_extra_room_without_repeating_title_tokens() {
    let server = FakeProwlarr::start().await;
    let mut release = fixtures::rich_release();
    release["title"] = serde_json::json!("Movie.2024.2160p.WEB-DL.DV.HDR10+.HEVC.DDP5.1-GROUP");
    release["indexerId"] = serde_json::json!(1);
    release["indexer"] = serde_json::json!("A Rather Long Indexer Name");
    server
        .lock()
        .search_payloads
        .insert("1".to_owned(), serde_json::json!([release]));
    let mut tui = TuiDriver::builder(&server.url)
        .query("wide")
        .indexer("The Pirate Bay")
        .size(160, 30)
        .build();
    tui.wait_loaded().await;
    for width in [160, 240] {
        tui.resize(width, 30);
        let screen = tui.paint();
        let h = header(&screen);
        let listing = screen.lines().skip_while(|&line| line != h).nth(1).unwrap();
        assert!(
            listing.contains("2160p WEB-DL DV HDR10+ HEVC DD+"),
            "{listing}"
        );
        assert!(listing.contains("A Rather Long Indexer Name"), "{listing}");
        assert!(listing.contains("Movie.2024-GROUP"), "{listing}");
        assert_eq!(listing.matches("2160p").count(), 1);
        assert_eq!(listing.matches("WEB-DL").count(), 1);
        tui.press_char(' ');
        let picked = tui.paint();
        assert!(picked.lines().any(|line| line.contains("Movie.2024-GROUP")
            && line.contains("A Rather Long Indexer Name")
            && !line.contains("DDP")));
        assert_bounded(&mut tui, width, 30);
    }
}

#[tokio::test]
async fn the_footer_separates_accent_key_from_readable_label_in_color_and_monochrome() {
    let server = FakeProwlarr::start().await;
    for no_color in [false, true] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("rich")
            .no_color(no_color)
            .size(120, 30)
            .build();
        tui.wait_loaded().await;
        for width in [80, 100, 120] {
            tui.resize(width, 24);
            let footer = tui.footer();
            assert!(footer.ends_with("q quit"), "{width}: {footer}");
            let x = cell_len(footer.strip_suffix("q quit").unwrap()) as u16;
            let key = tui.cell(x, 23);
            let label = tui.cell(x + 2, 23);
            assert_eq!(key.symbol(), "q");
            assert_eq!(label.symbol(), "q");
            assert!(key.modifier.contains(Modifier::BOLD));
            assert!(!label.modifier.contains(Modifier::BOLD));
            assert_eq!(label.fg, Color::Reset);
            assert_eq!(
                key.fg,
                if no_color {
                    Color::Reset
                } else {
                    Color::Magenta
                }
            );
            assert_eq!(label.bg, Color::Reset);
            assert_bounded(&mut tui, width, 24);
        }
    }
}
