//! Pure presentation, state and persistence contracts used by the TUI.
#[path = "tui_unit/quality_labels.rs"]
mod quality_labels;
#[path = "tui_unit/title_cuts.rs"]
mod title_cuts;
mod tui_harness;

use ratatui::{style::Style, text::Line};
use serde_json::json;
use std::{fs, sync::mpsc, time::Duration};
use trova::client::{GrabError, GrabOutcome};
use trova::tui::{
    ColumnLayout, GrabBatch, LayoutInputs, ResultRow, RowModel, SearchOutcome, SearchRequest,
    TuiWidth, compute_layout, grab_report_lines, grab_result_line, hanging_indent,
};
use trova::{
    formatting::cell_len,
    models::{ProtocolFilter, Release, SortOrder},
    titles::KindFilter,
    tui::{
        Action, Hint, HistoryWriter, LOAD_WARNING, ModeFilters, PROTOCOL_CYCLE, QueryHistory,
        TuiFilters, copy_link, cycle_next, fit, info_link, shared_title_prefix, title_cell,
    },
};

fn plain(line: Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

#[test]
fn reset_restores_launch_filters_in_only_the_current_mode() {
    let launch = TuiFilters::new(
        ProtocolFilter::Torrent,
        SortOrder::Quality,
        12u64.into(),
        None,
    );
    let mut modes = ModeFilters::new(launch.clone(), false);
    modes.live_mut().effective.kind = KindFilter::Packs;
    modes.live_mut().effective.sort_order = SortOrder::Newest;
    assert!(!modes.is_modified());
    modes.live_mut().effective.min_seeders = 3u64.into();
    assert!(modes.is_modified());
    assert!(modes.switch(true));
    assert_eq!(modes.live(), &launch);
    modes.live_mut().effective.sort_order = SortOrder::Title;
    modes.live_mut().sort_explicit = true;
    modes.live_mut().effective.hide_suspect = false;
    modes.live_mut().season_only = false;
    assert!(modes.is_modified() && modes.reset());
    assert_eq!(modes.live(), &launch);
    assert!(!modes.is_modified() && !modes.reset());
    assert!(modes.switch(false));
    assert_eq!(modes.live().effective.min_seeders, 3u64.into());
    assert!(modes.is_modified() && modes.reset());
    assert_eq!(modes.live(), &launch);
}

#[test]
fn protocol_cycle_widens_before_narrowing() {
    use ProtocolFilter::{Any, Torrent, Usenet};
    for (old, new) in [(Torrent, Any), (Any, Usenet), (Usenet, Torrent)] {
        assert_eq!(cycle_next(old, &PROTOCOL_CYCLE), new);
        assert_eq!(cycle_next(old, &[]), old);
    }
}

#[test]
fn recall_walks_all_entries_and_stops_at_both_endpoints() {
    let mut history = QueryHistory::default();
    for query in ["oldest", "newest"] {
        history.remember(query);
    }
    assert_eq!(history.recall(false, ""), None);
    assert_eq!(history.recall(true, ""), Some("newest"));
    assert_eq!(history.recall(true, "newest"), Some("oldest"));
    assert_eq!(history.recall(true, "oldest"), None);
    assert_eq!(history.recall(false, "oldest"), Some("newest"));
    assert_eq!(history.recall(false, "newest"), Some(""));
    assert_eq!(history.recall(false, ""), None);
}

#[test]
fn recall_casefolds_prefixes_and_restores_exact_draft() {
    let mut history = QueryHistory::default();
    for query in ["Straße one", "side Straße", "strasse two", "other"] {
        history.remember(query);
    }
    assert_eq!(history.recall(true, "ße"), None);
    assert_eq!(history.recall(false, "ße"), None);
    assert_eq!(history.recall(true, "  STRASSE  "), Some("strasse two"));
    assert_eq!(history.recall(true, "strasse two"), Some("Straße one"));
    assert_eq!(history.recall(true, "Straße one"), None);
    assert_eq!(history.recall(false, "Straße one"), Some("strasse two"));
    assert_eq!(history.recall(false, "strasse two"), Some("  STRASSE  "));
    history.recall(true, "");
    history.reset_cursor();
    assert_eq!(history.recall(true, "si"), Some("side Straße"));
    assert_eq!(history.recall(false, "side Straße"), Some("si"));
}

#[test]
fn history_sanitizes_before_dedup_and_evicts_the_oldest() {
    let mut history = QueryHistory::default();
    for query in ["safe query", "other", "safe\x07 query", "\x07"] {
        history.remember(query);
    }
    assert_eq!(history.entries(), ["other", "safe query"]);
    for i in 0..205 {
        history.remember(&i.to_string());
    }
    history.remember("200");
    assert_eq!(history.entries().len(), 200);
    assert_eq!(history.entries()[0], "5");
    assert_eq!(history.entries().last().unwrap(), "200");
    assert_eq!(history.entries().iter().filter(|q| *q == "200").count(), 1);
}

#[test]
fn history_bad_payloads_are_rejected_as_a_whole_and_can_be_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history");
    for invalid in [
        b"{".as_slice(),
        b"{}",
        b"[1]",
        br#"["valid", null]"#,
        br#""query""#,
        b"\xff",
    ] {
        fs::write(&path, invalid).unwrap();
        assert_eq!(
            QueryHistory::load(&path).err(),
            Some(LOAD_WARNING),
            "{invalid:?}"
        );
        let (warn, warnings) = mpsc::channel();
        let writer = HistoryWriter::start(path.clone(), move || warn.send(()).unwrap()).unwrap();
        writer.enqueue("recovered");
        writer.close();
        assert!(warnings.try_recv().is_err());
        assert_eq!(QueryHistory::load(&path).unwrap().entries(), ["recovered"]);
    }
}

#[test]
fn history_writer_retries_queries_after_failed_replace() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("private");
    let path = dir.join("history");
    let (warn, warnings) = mpsc::channel();
    let (release, paused) = mpsc::channel();
    let writer = HistoryWriter::start(path.clone(), move || {
        warn.send(()).unwrap();
        paused.recv_timeout(Duration::from_secs(5)).unwrap();
    })
    .unwrap();
    fs::create_dir_all(&path).unwrap();
    let sentinel = path.join("untouched");
    fs::write(&sentinel, b"old data").unwrap();
    assert_eq!(QueryHistory::load(&path).err(), Some(LOAD_WARNING));
    writer.enqueue("first");
    warnings.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(fs::read(&sentinel).unwrap(), b"old data");
    let names = || {
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    assert_eq!(
        names(),
        ["history", "history.lock"],
        "temporary file leaked"
    );
    fs::rename(&dir, temp.path().join("blocked")).unwrap();
    writer.enqueue("second");
    writer.enqueue("last");
    release.send(()).unwrap();
    writer.close();
    assert!(warnings.try_recv().is_err());
    // The failed query is retried, older than those queued after it.
    assert_eq!(
        QueryHistory::load(&path).unwrap().entries(),
        ["first", "second", "last"]
    );
    assert_eq!(names(), ["history", "history.lock"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn tracker_links_fail_closed_on_schemes_controls_whitespace_and_nested_keys() {
    let key = "SecretKey+1/2";
    for url in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "ftp://t.invalid/x",
        "https://",
        "https:t.invalid",
        "https://t.invalid/a b",
        "https://t.invalid/a\u{a0}b",
        "https://t.invalid/\x1b]52;c;x\x07",
        "https://t.invalid/d?ApiKey=other",
        "https://t.invalid/d?%252561pikey=other",
        "https://t.invalid/d?token=SecretKey%2B1%2F2",
        "https://t.invalid/d/SecretKey%2B1%2F2/file.torrent",
        "https://t.invalid/d?token=SecretKey%252B1%252F2",
        "https://t.invalid/d?token=SecretKey%25252B1%25252F2",
        "https://t.invalid/d?token=hello%252525252520world",
    ] {
        let release =
            Release::from_payload(&json!({"title":"Film","downloadUrl":url,"infoUrl":url}))
                .unwrap();
        assert_eq!(copy_link(&release, key), None, "{url}");
        assert_eq!(info_link(&release, key), None, "{url}");
    }
    let magnet = "magnet:?xt=urn:btih:0123456789ABCDEF&dn=Show+2024+%281080p%29&tr=http%3A%2F%2Ft.invalid%2Fa%3Ftag%3Da%2520b";
    let web = "https://t.invalid/d?passkey=fixture";
    let release = Release::from_payload(
        &json!({"title":"Film","guid":magnet,"downloadUrl":web,"infoUrl":web}),
    )
    .unwrap();
    assert_eq!(copy_link(&release, key), Some(magnet));
    assert_eq!(info_link(&release, key), Some(web));
}

#[test]
fn shared_prefix_is_bounded_by_quality_tokens_and_whole_graphemes() {
    for (pair, expected) in [
        (["Movie.2012.LOWSEED", "Movie.2012.NOGUID"], "Movie.2012."),
        (["The 1080p", "The 720p"], ""),
        (["The Film 1080p", "The Film 720p"], "The Film "),
        (["Show 2024", "Show 2024 1080p"], ""),
        (
            ["Fixture.Movie.2024.CAM-GRP1", "Fixture.Movie.2024.CAM-GRP2"],
            "Fixture.Movie.",
        ),
        (
            ["Show.2024.Blu-Ray.GRP1", "Show.2024.Blu-Ray.GRP2"],
            "Show.2024.",
        ),
        (["Show.2024.H.264.A", "Show.2024.H.265.B"], "Show.2024."),
        (
            [
                "Fixture.Show.2024.Dolby.Vision.A",
                "Fixture.Show.2024.Dolby.Atmos.B",
            ],
            "Fixture.Show.2024.",
        ),
        (["东京 1080p", "东京 720p"], ""),
        (
            ["东京故事 2024 1080p", "东京故事 2024 720p"],
            "东京故事 2024 ",
        ),
        (["Fixture.Movie.2024.e\u{301}", "Fixture.Movie.2024.e"], ""),
        (
            [
                "Fixture.Movie.2024.e\u{301}.A",
                "Fixture.Movie.2024.e\u{301}.B",
            ],
            "Fixture.Movie.2024.e\u{301}.",
        ),
    ] {
        assert_eq!(shared_title_prefix(pair), expected, "{pair:?}");
    }
    assert_eq!(shared_title_prefix([]), "");
    assert_eq!(shared_title_prefix(["Solo.2012.1080p"]), "");
}

#[test]
fn kind_marker_is_skipped_for_a_matching_whole_token() {
    for (title, prefix, expected) in [
        ("S01E05 1080p", "", "S01E05"),
        ("Show S01E05 1080p", "Show ", "S01E05"),
        ("S01E01-E07 1080p", "", "S01E01-E07"),
        ("S02 1080p", "", "S02"),
        ("S01E05v2 1080p", "", "S01E05v2"),
        ("S01E05x265 1080p", "", "S01E05 S01E05x265"),
        ("S01-S03 1080p", "", "S01-S03"),
        ("S01 - S03 1080p", "", "S01 - S03"),
        ("Seasons 1 - 3 1080p", "", "Seasons 1 - 3"),
        ("Show S01E05 1080p", "", "Show S01E05"),
        ("Show.s01e05.720p", "", "Show.s01e05"),
    ] {
        assert_eq!(
            plain(title_cell(title, prefix, 50, Style::default(), None, true)),
            expected,
            "{title}"
        );
    }
}

#[test]
fn footer_shortens_before_it_drops_optional_actions() {
    use Action::*;
    let hints = [
        (Retry, "r", "retry"),
        (Back, "esc", "restore results"),
        (Grab, "d", "progress"),
        (ToggleFilterBar, "f", "filters"),
        (Browse, "b", "browse"),
        (CycleProtocol, "p", "protocol"),
        (ToggleHideLibrary, "l", "hide owned"),
        (FocusQuery, "/", "query"),
        (Help, "?", "help"),
        (Quit, "q", "quit"),
    ]
    .map(|(action, key, label)| Hint { action, key, label });
    let wide = plain(fit(&hints, 120));
    assert!(
        wide.starts_with("r retry  esc restore results  d progress"),
        "{wide}"
    );
    assert!(
        wide.contains("p protocol") && wide.contains("l hide owned"),
        "{wide}"
    );
    let short = plain(fit(&hints, 108));
    for hint in ["p proto ", "l owned", "b browse"] {
        assert!(short.contains(hint), "{short}");
    }
    assert!(cell_len(&short) <= 106);
    let narrow = plain(fit(&hints, 80));
    assert!(cell_len(&narrow) <= 78, "{narrow}");
    assert!(
        !narrow.contains("b browse") && narrow.contains("f filters"),
        "{narrow}"
    );
    for hint in [
        "r retry",
        "d progress",
        "esc restore results",
        "/ query",
        "? help",
        "q quit",
    ] {
        assert!(narrow.contains(hint), "{narrow}");
    }
    // Never offer a truncated command, even below the 80-column floor.
    for width in 2..80 {
        let tiny = plain(fit(&hints, width));
        assert!(cell_len(&tiny) <= width - 2, "{width}: {tiny}");
    }
}

#[test]
fn optional_chrome_yields_before_the_last_available_result() {
    let input = LayoutInputs {
        height: 10,
        has_filter_chips: true,
        has_show_status: true,
        status_rows_needed: 12,
        ..LayoutInputs::default()
    };
    for (height, chips, status, chrome) in [
        (10, true, true, 6),
        (9, true, false, 5),
        (8, false, false, 4),
    ] {
        let plan = compute_layout(LayoutInputs { height, ..input });
        assert_eq!(
            (plan.filter_chips_visible, plan.show_status_visible),
            (chips, status)
        );
        assert_eq!(
            (plan.chrome_rows, plan.status_rows, plan.default_body_rows),
            (chrome, 2, 1)
        );
    }
    assert!(
        compute_layout(LayoutInputs {
            height: 9,
            has_filter_chips: false,
            ..input
        })
        .show_status_visible
    );
    let tiny = compute_layout(LayoutInputs {
        height: 3,
        splash: true,
        ..input
    });
    assert!(!tiny.filter_chips_visible && !tiny.show_status_visible);
    assert_eq!(
        (
            tiny.selection_rows,
            tiny.chrome_rows,
            tiny.status_rows,
            tiny.default_body_rows
        ),
        (1, 3, 2, 1)
    );
}

#[test]
fn detail_budget_keeps_the_minimum_table_and_releases_unused_rows() {
    let input = LayoutInputs {
        filter_bar_open: true,
        details_requested: true,
        status_rows_needed: 12,
        ..LayoutInputs::default()
    };
    for (height, requested, details, status, body) in [
        (24, 6, 6, 6, 1),
        (40, 9, 9, 12, 8),
        (20, 9, 6, 2, 1),
        (19, 9, 0, 7, 1),
    ] {
        let plan = compute_layout(LayoutInputs {
            height,
            details_rows: requested,
            ..input
        });
        assert_eq!(
            (plan.details_rows, plan.status_rows, plan.default_body_rows),
            (details, status, body),
            "height {height}"
        );
    }
    for (height, selection) in [(13, 1), (14, 2)] {
        let plan = compute_layout(LayoutInputs {
            height,
            details_requested: false,
            show_selection: true,
            status_rows_needed: 0,
            ..input
        });
        assert_eq!(
            (plan.selection_rows, plan.default_body_rows),
            (selection, 1)
        );
    }
    for (requested, details, status, body) in [(30, 16, 2, 1), (5, 5, 5, 9)] {
        let plan = compute_layout(LayoutInputs {
            height: 24,
            details_rows: requested,
            filter_bar_open: false,
            status_rows_needed: 5,
            ..input
        });
        assert_eq!(
            (plan.details_rows, plan.status_rows, plan.default_body_rows),
            (details, status, body)
        );
    }
}

#[test]
fn result_column_budget_from_80_to_200_preserves_the_title_floor() {
    for width in 80..=200 {
        for protocol in [false, true] {
            for library in [false, true] {
                let columns = ColumnLayout::for_width(width, protocol, library);
                assert!(columns.show_age);
                assert!(columns.title >= TuiWidth::TITLE_FLOOR && columns.title < width);
                assert_eq!(columns.show_indexer, width >= 100);
                assert_eq!(columns.show_leech, width >= 100);
                assert!(!columns.show_quality || width >= 120 && columns.title >= 42);
                if width == 120 && protocol {
                    assert!(!columns.show_quality);
                }
            }
        }
    }
}

#[test]
fn bounded_contextual_titles_fit_in_narrow_and_wide_cells() {
    let size = 64 * 1024;
    for title in [
        format!("{}x", "2019.".repeat(size / 5)),
        format!("Movie.{}-GRP", "DV.".repeat(size / 3)),
        format!(
            "Movie.2019.1080p.BluRay.DTS.{}9.9.x264-GRP",
            "1.1.".repeat(size / 4)
        ),
    ] {
        for quality in [None, Some(TuiWidth::QUALITY_CELLS)] {
            for width in [1, 12, 40, 120] {
                let shown = plain(title_cell(
                    &title,
                    "",
                    width,
                    Style::default(),
                    quality,
                    false,
                ));
                assert!(
                    cell_len(&shown) <= width && shown.ends_with('…'),
                    "{width}: {shown}"
                );
                assert_eq!(shown.matches('…').count(), 1);
            }
        }
    }
}

#[test]
fn confirmation_wraps_entire_512_kib_title_and_keeps_graphemes_whole() {
    let long = format!("Movie.{}", "DV.".repeat((512 * 1024) / 3));
    let wrapped = hanging_indent(&Line::raw("1. "), &Line::raw(&long), 90);
    let mut joined = String::with_capacity(long.len());
    for (index, line) in wrapped.into_iter().enumerate() {
        let shown = plain(line);
        assert!(cell_len(&shown) <= 90);
        joined.push_str(
            shown
                .strip_prefix(if index == 0 { "1. " } else { "   " })
                .unwrap(),
        );
    }
    assert!(joined == long, "hanging indent altered the input");
    let graphemes = "東e\u{301}京".repeat(30);
    let wrapped = hanging_indent(&Line::raw("1. "), &Line::raw(&graphemes), 10);
    let chunks: Vec<_> = wrapped.into_iter().map(plain).collect();
    assert!(
        chunks
            .iter()
            .all(|chunk| cell_len(chunk) <= 10 && !chunk[3..].starts_with('\u{301}'))
    );
    assert_eq!(
        chunks.iter().map(|chunk| &chunk[3..]).collect::<String>(),
        graphemes
    );
}

fn release(title: &str, target: &str, hash: &str, seeders: u64) -> Release {
    Release::from_payload(&json!({"title":title,"indexerId":1,"protocol":"torrent","guid":target,"infoHash":hash,"seeders":seeders})).unwrap()
}

fn browse_filters() -> TuiFilters {
    let mut filters = TuiFilters::new(ProtocolFilter::Any, SortOrder::Seeders, 0u64.into(), None);
    filters.derive_automatic(&SearchRequest::new("", true, None, None));
    filters
}

fn browse_outcome(releases: Vec<Release>) -> SearchOutcome {
    SearchOutcome::new(SearchRequest::new("", true, None, None), releases, None)
}

#[test]
fn encode_groups_require_exact_unambiguous_media() {
    let filters = browse_filters();
    for (left, right, same) in [
        ("Show.S01E02.1080p", "show S1E002 720p", true),
        ("Show.S01E01-E03.1080p", "Show.S01E01E02E03.720p", true),
        ("Show.S01E01-E03.1080p", "Show.S01E01E03.720p", false),
        ("Show.S01E01-E03.1080p", "Show.S01E01.720p", false),
        ("Show.S01E01.1080p", "Show.S02E01.720p", false),
        ("Show.S01E01.1080p", "Show.S01E01.720p.Part2", false),
        ("Show.S01E01.1080p", "Show.S01E01.720p.S02", false),
        ("Show.S01E01.1080p", "Other.Show.S01E01.720p", false),
        ("Show.2024.S01E01.1080p", "Show.2021.S01E01.720p", false),
        ("Show.S01.1080p", "Show.S01.720p", false),
        (
            "Film.Part.Two.2024.1080p",
            "film part two (2024) 720p",
            true,
        ),
        ("1917.2019.1080p", "1917 (2019) 720p", true),
        ("Movie.2024.1080p", "Movie.2013.720p", false),
        ("Movie.2024.1080p", "Movie.720p", false),
        ("Movie.2024.1080p", "Movie.2024.720p.Directors.Cut", false),
        (
            "Movie.2024.1080p",
            "Movie.2024.720p.And.Other.Movie.1080p",
            false,
        ),
        ("News.2024.09.10.1080p", "News.2024.09.10.720p", false),
        ("Show.2024.1x02.1080p", "Show.2024.1x02.720p", false),
        ("C++.2024.1080p", "C.2024.720p", false),
    ] {
        let mut model = RowModel::new(10, true);
        let releases = vec![
            release(left, "left", &"a".repeat(40), 20),
            release(right, "right", &"b".repeat(40), 10),
        ];
        model.derive(Some(browse_outcome(releases)), &filters);
        assert_eq!(model.len(), if same { 1 } else { 2 }, "{left} / {right}");
        if same {
            assert!(model.toggle_group(0));
        }
        let mut shown: Vec<_> = model.rows().map(|row| row.release.title.as_str()).collect();
        let mut expected = [left, right];
        shown.sort_unstable();
        expected.sort_unstable();
        assert_eq!(shown, expected);
    }
}

#[test]
fn conflicting_claims_at_shared_target_keep_the_exact_pick() {
    let filters = browse_filters();
    let mut first = release("Fixture Film 2024 1080p", "shared", &"a".repeat(40), 10);
    first.magnet_url = Some(format!("magnet:?xt=urn:btih:{}", "b".repeat(40)));
    let mut second = first.clone();
    second.info_hash = Some("c".repeat(40));
    second.seeders = Some(80u64.into());
    let outcome = browse_outcome(vec![first.clone(), second.clone()]);
    let mut model = RowModel::new(10, true);
    model.derive(Some(outcome.clone()), &filters);
    assert_eq!(model.len(), 2);
    assert!(model.row(0).is_some_and(|row| *row.release == second));
    assert!(model.set_selected(1, true));
    model.derive(Some(outcome), &filters);
    let picked = model.picked();
    assert_eq!(picked.len(), 1);
    assert!(*picked[0].release == first);
}

#[test]
fn batch_snapshots_keep_sending_separate_from_sent_and_dropped() {
    let rows = ["Success", "First Error", "Second Error", "Unsent"]
        .into_iter()
        .enumerate()
        .map(|(i, title)| ResultRow::new(i + 1, release(title, title, "", 10)))
        .collect();
    let batch = GrabBatch::for_rows(rows, vec![]);
    assert!(batch.claim(0));
    let sending = batch.snapshot();
    assert_eq!(
        (
            sending.in_flight,
            sending.sent(),
            sending.queued(),
            sending.dropped()
        ),
        (Some(0), 0, 3, 0)
    );
    batch.complete(0, Ok(()));
    assert!(batch.claim(1));
    batch.complete(
        1,
        Err(GrabError {
            outcome: GrabOutcome::Rejected,
            message: "first reason".into(),
        }),
    );
    assert!(batch.claim(2));
    batch.request_abort();
    assert!(!batch.claim(3));
    let aborted = batch.snapshot();
    assert!(aborted.abort && !aborted.done);
    assert_eq!(
        (
            aborted.in_flight,
            aborted.sent(),
            aborted.queued(),
            aborted.dropped()
        ),
        (Some(2), 2, 1, 0)
    );
    batch.complete(
        2,
        Err(GrabError {
            outcome: GrabOutcome::Unknown,
            message: "second reason".into(),
        }),
    );
    batch.finish();
    let done = batch.snapshot();
    assert!(done.abort && done.done);
    assert_eq!(
        (
            done.grabbed(),
            done.failed_count(),
            done.sent(),
            done.in_flight,
            done.dropped()
        ),
        (1, 2, 3, None, 1)
    );
    assert_eq!(
        plain(grab_result_line(&batch)),
        "✓ 1 grabbed · ✗ 2 failed (First Error, +1 more) · 1 not sent"
    );
    assert_eq!(
        grab_report_lines(&batch),
        [
            "1 grabbed, 2 failed, 1 not sent",
            "  ✓ 1. Success",
            "  2. First Error: first reason",
            "  3. Second Error: second reason",
            "  not sent (quit before their turn): 4"
        ]
    );
    assert_eq!(sending.outcomes, [None, None, None, None]);
}

#[tokio::test]
async fn link_actions_emit_exact_osc52_in_local_ssh_and_tmux_sessions() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use crossterm::event::KeyCode::Enter;
    use trova::tui::LinkSession;
    use tui_harness::{TuiDriver, server::FakeProwlarr};

    fn expected_osc(link: &str, wrapped: bool) -> Vec<u8> {
        let bare = format!("\x1b]52;c;{}\x07", STANDARD.encode(link));
        if wrapped {
            format!("{bare}\x1bPtmux;\x1b{bare}\x1b\\").into_bytes()
        } else {
            bare.into_bytes()
        }
    }

    let fake = FakeProwlarr::start().await;
    for (ssh, tmux, opener_fails) in [
        (false, false, false),
        (false, false, true),
        (true, false, false),
        (false, true, true),
        (true, true, false),
    ] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("links")
            .links(LinkSession { ssh, tmux })
            .open_fails(opener_fails)
            .build();
        driver.wait_loaded().await;
        // Direct c/o work on the cursor row without opening details first.
        driver.press_char('c');
        assert_eq!(
            driver.osc,
            expected_osc("magnet:?xt=urn:btih:LNK1", ssh || tmux)
        );
        assert!(driver.opened_urls.is_empty());
        driver.clear_io();
        let page = "https://tracker.example/details/1";
        driver.press_char('o');
        if ssh {
            assert!(driver.opened_urls.is_empty());
        } else {
            assert_eq!(driver.opened_urls, [page]);
        }
        if ssh || opener_fails {
            assert_eq!(driver.osc, expected_osc(page, ssh || tmux));
        } else {
            assert!(driver.osc.is_empty());
        }
        driver.clear_io();
        driver.press(Enter);
        driver.press_char('c');
        assert_eq!(
            driver.osc,
            expected_osc("magnet:?xt=urn:btih:LNK1", ssh || tmux)
        );
        assert!(driver.opened_urls.is_empty());
        driver.clear_io();
        driver.press_char('o');
        if ssh {
            assert!(driver.opened_urls.is_empty());
        } else {
            assert_eq!(driver.opened_urls, [page]);
        }
        if ssh || opener_fails {
            assert_eq!(driver.osc, expected_osc(page, ssh || tmux));
        } else {
            assert!(driver.osc.is_empty());
        }
        let screen = driver.paint();
        assert!(
            !screen.contains(page) && !screen.contains("magnet:?xt"),
            "{screen}"
        );
    }
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn no_color_removes_palette_styles_but_not_focus_and_emphasis() {
    use crossterm::event::KeyCode::Enter;
    use ratatui::style::{Color, Modifier};
    use tui_harness::{TuiDriver, server::FakeProwlarr};

    let fake = FakeProwlarr::start().await;
    let mut frames = Vec::new();
    for no_color in [false, true] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("rich")
            .no_color(no_color)
            .size(160, 32)
            .build();
        driver.wait_loaded().await;
        driver.press(Enter);
        let screen = driver.paint();
        assert!(screen.contains("Rich.Film.2024.2160p"), "{screen}");
        let cells = &driver.buffer().content;
        assert_eq!(
            cells
                .iter()
                .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset),
            !no_color
        );
        assert!(cells.iter().any(|cell| if no_color {
            cell.modifier.contains(Modifier::REVERSED)
        } else {
            cell.bg == Color::DarkGray
        }));
        assert!(
            cells
                .iter()
                .any(|cell| cell.modifier.contains(Modifier::BOLD))
        );
        frames.push(screen);
    }
    assert_eq!(frames[0], frames[1]);
}

#[tokio::test]
async fn closing_browse_draft_does_not_clear_the_unrelated_validation_message() {
    use crossterm::event::KeyCode::{Enter, Esc};
    use tui_harness::{TuiDriver, server::FakeProwlarr};

    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    driver.wait_loaded().await;
    let searches = fake.raw_search_calls();
    driver.press_char('b');
    let prompt = driver.paint();
    driver.press(Enter);
    let error = driver.paint();
    assert_ne!(prompt, error);
    assert!(error.contains("browse requires categories"), "{error}");
    driver.press(Esc);
    let after = driver.paint();
    assert!(after.contains("browse requires categories"), "{after}");
    assert!(!after.contains("│categories"), "{after}");
    assert_eq!(fake.raw_search_calls(), searches);
}
