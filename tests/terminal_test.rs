//! Human terminal output. Golden files under `tests/terminal/` were rendered
//! by the reference implementation from the same scenarios (see
//! `tests/terminal/generate.py`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use find_torrent::library::LibraryScan;
use find_torrent::models::{
    ConfigDefaults, GrabSummary, IndexerRef, ProtocolFilter, Release, ReleaseProtocol,
};
use find_torrent::results::{
    ExclusionReason, FilteredResults, LaunchFilters, Overlays, Suspicion, filter_results,
};
use find_torrent::terminal::{
    Activity, ColumnsProbe, DisplayRow, Listing, TerminalEnv, TerminalUi,
};
use find_torrent::titles::KindFilter;

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);
impl Write for Buffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

struct Harness {
    ui: TerminalUi,
    out: Buffer,
    err: Buffer,
}

fn harness(env: TerminalEnv, no_color: bool) -> Harness {
    let (out, err) = (Buffer::default(), Buffer::default());
    let ui = TerminalUi::with_env(
        no_color,
        false,
        &env,
        Box::new(out.clone()),
        Box::new(err.clone()),
    );
    Harness { ui, out, err }
}

fn columns(width: usize) -> ColumnsProbe {
    Arc::new(move || Some(width))
}

fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// A terminal (or pipe) whose escape support is switched off, so layout is
/// compared as plain text.
fn plain(width: usize, piped: bool, columns_env: bool) -> Harness {
    let mut env_vars = vec![("TTY_COMPATIBLE".to_owned(), "0".to_owned())];
    if columns_env {
        env_vars.push(("COLUMNS".to_owned(), width.to_string()));
    }
    harness(
        TerminalEnv {
            stdin_tty: !piped,
            stdout_tty: !piped,
            stderr_tty: !piped,
            terminal_columns: Some(columns(width)),
            vars: env_vars.into_iter().collect(),
        },
        true,
    )
}

fn color_tty(pairs: &[(&str, &str)]) -> Harness {
    harness(
        TerminalEnv {
            stdin_tty: true,
            stdout_tty: true,
            stderr_tty: true,
            terminal_columns: Some(columns(100)),
            vars: vars(pairs),
        },
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn release(
    title: &str,
    indexer: &str,
    protocol: ReleaseProtocol,
    seeders: Option<u64>,
    size: Option<u64>,
    age_days: Option<i64>,
    info_hash: Option<&str>,
    grabbable: bool,
) -> Release {
    Release {
        title: title.into(),
        indexer: indexer.into(),
        protocol,
        seeders,
        size_bytes: size,
        published: age_days.map(|days| Utc::now() - Duration::days(days)),
        info_hash: info_hash.map(Into::into),
        guid: grabbable.then(|| "g".into()),
        indexer_id: Some(1),
        leechers: None,
        files: None,
        category: None,
        magnet_url: None,
        download_url: None,
        info_url: None,
    }
}

fn base_releases() -> Vec<Release> {
    use ReleaseProtocol::*;
    let cjk = "映画".repeat(40) + "XYZEND";
    vec![
        release(
            "Movie.2012.1080p.BluRay.x264-GOOD",
            "TorrentLeech",
            Torrent,
            Some(300),
            Some(3_000_000_000),
            Some(10),
            Some("aaaaaaaaaaaaaaaaaaaa"),
            true,
        ),
        release(
            "Amélie.2001.1080p.WEB-DL",
            "Pirate",
            Torrent,
            Some(1234),
            Some(1023 * 1024 * 1024 + 1_000_000),
            Some(400),
            None,
            true,
        ),
        release(&cjk, "X", Torrent, None, None, None, None, true),
        release(
            "Usenet.Thing.2020",
            "NZBgeek",
            Usenet,
            None,
            Some(512),
            Some(1),
            None,
            true,
        ),
        release(
            "Unknown.Proto.Thing",
            "Some Very Long Indexer Name Here",
            Unknown,
            Some(3),
            Some(2048),
            None,
            None,
            false,
        ),
    ]
}

fn launch(flags: ConfigDefaults, browse: bool, kind: Option<KindFilter>) -> LaunchFilters {
    LaunchFilters::resolve(&flags, &ConfigDefaults::default(), browse, false, kind)
}

fn counts(
    received: usize,
    filtered: usize,
    unique: usize,
    hidden: &[(ExclusionReason, usize)],
) -> FilteredResults {
    FilteredResults {
        kept: (0..received.min(unique)).collect(),
        unhidden: vec![],
        hidden: hidden.iter().copied().collect(),
        flags: vec![],
        received_count: received,
        filtered_count: filtered,
        deduplicated_count: unique,
        suspect_total: 0,
        foreign_total: 0,
    }
}

const ARCHIVE: Suspicion = Suspicion::Archive("iso");

fn base_rows(releases: &[Release]) -> Vec<DisplayRow<'_>> {
    releases
        .iter()
        .enumerate()
        .map(|(index, release)| DisplayRow {
            release,
            library_match: (index == 1).then(|| "Amélie (2001)".into()),
            suspect: (index == 2).then_some(&ARCHIVE),
        })
        .collect()
}

fn golden(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/terminal/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn listing_tables_match_the_reference_layout() {
    let releases = base_releases();
    let rows = base_rows(&releases);
    let results = counts(5, 5, 5, &[]);
    let library = LibraryScan::new(None, None);
    let any = ConfigDefaults {
        protocol_filter: Some(ProtocolFilter::Any),
        ..Default::default()
    };
    for (name, width, piped, columns_env, flags, expected_width) in [
        (
            "pipe_default",
            200,
            true,
            false,
            ConfigDefaults::default(),
            268,
        ),
        ("pipe_any", 200, true, false, any.clone(), 278),
        ("cols100", 100, true, true, ConfigDefaults::default(), 100),
        ("tty80", 80, false, false, ConfigDefaults::default(), 80),
        ("tty120_any", 120, false, false, any.clone(), 120),
        ("tty40", 40, false, false, ConfigDefaults::default(), 40),
        ("tty30_any", 30, false, false, any.clone(), 30),
    ] {
        let h = plain(width, piped, columns_env);
        let launch = launch(flags, false, None);
        h.ui.render_results(&Listing {
            rows: &rows,
            query: "movie",
            browse: false,
            launch: &launch,
            results: &results,
            matched_indexers: None,
            library: &library,
        })
        .unwrap();
        assert_eq!(h.out.text(), golden(name), "{name}");
        assert_eq!(h.ui.width(), expected_width, "{name} width");
    }
}

#[test]
fn summary_reports_counts_hidden_rows_and_every_active_filter() {
    let releases = [release(
        "Show.S01.1080p.WEB-DL.ENG-GRP",
        "Idx",
        ReleaseProtocol::Torrent,
        Some(50),
        Some(1_500_000_000),
        None,
        None,
        true,
    )];
    let rows = [DisplayRow {
        release: &releases[0],
        library_match: None,
        suspect: None,
    }];
    let library = LibraryScan::new(None, None);
    let launch = launch(
        ConfigDefaults {
            resolution: Some(["1080p".into(), "2160p".into()].into()),
            english_only: Some(true),
            hide_suspect: Some(false),
            max_size_bytes: Some(4_831_838_208),
            categories: Some(vec![5000, 2000]),
            min_seeders: Some(1234),
            ..Default::default()
        },
        false,
        Some(KindFilter::Packs),
    );
    use ExclusionReason::*;
    let results = counts(
        1500,
        1400,
        1300,
        &[(Suspect, 1), (English, 1001), (Kind, 1), (Resolution, 2)],
    );
    let indexers = [
        IndexerRef {
            indexer_id: 1,
            name: "Alpha".into(),
            enabled: true,
        },
        IndexerRef {
            indexer_id: 2,
            name: "Beta\x1b[31m".into(),
            enabled: true,
        },
    ];
    let h = plain(160, false, false);
    h.ui.render_results(&Listing {
        rows: &rows,
        query: "Show",
        browse: false,
        launch: &launch,
        results: &results,
        matched_indexers: Some(&indexers),
        library: &library,
    })
    .unwrap();
    assert_eq!(h.out.text(), golden("summary_full"));

    let h = plain(160, false, false);
    let launch_episodes =
        self::launch(ConfigDefaults::default(), false, Some(KindFilter::Episodes));
    let results = counts(1, 1, 1, &[(Kind, 2), (Suspect, 1)]);
    h.ui.render_results(&Listing {
        rows: &[],
        query: "Show",
        browse: false,
        launch: &launch_episodes,
        results: &results,
        matched_indexers: None,
        library: &library,
    })
    .unwrap();
    assert_eq!(h.out.text(), golden("summary_empty"));

    let h = plain(60, false, false);
    let browse = self::launch(
        ConfigDefaults {
            categories: Some(vec![2000]),
            protocol_filter: Some(ProtocolFilter::Usenet),
            ..Default::default()
        },
        true,
        None,
    );
    let results = counts(0, 0, 0, &[]);
    h.ui.render_results(&Listing {
        rows: &[],
        query: "",
        browse: true,
        launch: &browse,
        results: &results,
        matched_indexers: None,
        library: &library,
    })
    .unwrap();
    assert_eq!(h.out.text(), golden("browse_empty_wrap60"));
}

/// The reference domain suite's `test_terminal_ui_summary_lists_active_view_filters`,
/// through the real exclusion pipeline.
#[test]
fn summary_lists_active_view_filters() {
    let releases = [release(
        "Show.S01.1080p.WEB-DL.ENG-GRP",
        "Idx",
        ReleaseProtocol::Torrent,
        Some(50),
        Some(1_500_000_000),
        None,
        None,
        true,
    )];
    let library = LibraryScan::new(None, None);
    let filters_line = |launch: &LaunchFilters, releases: &[Release]| {
        let results = filter_results(releases, &launch.filters, Overlays::default());
        let rows: Vec<_> = results
            .displayed(400)
            .iter()
            .map(|&i| DisplayRow {
                release: &releases[i],
                library_match: None,
                suspect: None,
            })
            .collect();
        let h = plain(160, false, false);
        h.ui.render_results(&Listing {
            rows: &rows,
            query: "Show",
            browse: false,
            launch,
            results: &results,
            matched_indexers: None,
            library: &library,
        })
        .unwrap();
        h.out
            .text()
            .lines()
            .find(|line| line.starts_with("Filters:"))
            .unwrap()
            .to_owned()
    };
    let active = launch(
        ConfigDefaults {
            resolution: Some(BTreeSet::from(["1080p".into(), "2160p".into()])),
            english_only: Some(true),
            hide_suspect: Some(false),
            ..Default::default()
        },
        false,
        Some(KindFilter::Packs),
    );
    let line = filters_line(&active, &releases);
    for fragment in [
        "resolution 2160p,1080p",
        "kind packs",
        "English only",
        "including suspect",
    ] {
        assert!(line.contains(fragment), "{fragment} missing from {line}");
    }
    let default = launch(ConfigDefaults::default(), false, None);
    assert!(filters_line(&default, &[]).contains("hiding suspect"));
}

#[test]
fn selection_confirmation_and_outcomes_match_the_reference() {
    let releases = base_releases();
    let rows = base_rows(&releases)
        .into_iter()
        .map(|row| DisplayRow {
            suspect: None,
            ..row
        })
        .collect::<Vec<_>>();
    let h = plain(80, false, false);
    let ui = &h.ui;
    ui.render_selection_list(&rows).unwrap();
    ui.invalid_selection("bad value: 'zz\x1bz'").unwrap();
    ui.render_confirmation(&rows, &[0, 1, 2, 3, 4]).unwrap();
    ui.cancelled().unwrap();
    ui.grab_succeeded(1, &releases[0]).unwrap();
    ui.grab_failed(2, &releases[1], "outcome is unknown;\ncheck history")
        .unwrap();
    ui.final_summary(&GrabSummary {
        requested: 3,
        attempted: 2,
        succeeded: 1,
        skipped: 1,
        shared: 1,
    })
    .unwrap();
    ui.final_summary(&GrabSummary {
        requested: 1,
        attempted: 1,
        succeeded: 1,
        skipped: 0,
        shared: 0,
    })
    .unwrap();
    ui.show_status(&format!("Show: S01E01–S01E05 on disk {}", "x".repeat(100)))
        .unwrap();
    ui.warning("first line\n\tsecond\x1b line  \nthird")
        .unwrap();
    ui.error("bad thing happened").unwrap();
    assert_eq!(h.out.text(), golden("interactive80"));
    assert_eq!(h.err.text(), golden("interactive80_err"));

    let unmatched: Vec<_> = rows
        .iter()
        .map(|row| DisplayRow {
            library_match: None,
            ..row.clone()
        })
        .collect();
    let h = plain(40, false, false);
    h.ui.render_selection_list(&unmatched).unwrap();
    h.ui.render_confirmation(&unmatched, &[0, 2]).unwrap();
    h.ui.warning(
        "a long warning message that certainly needs to wrap across several lines of output",
    )
    .unwrap();
    assert_eq!(h.out.text(), golden("interactive40"));
    assert_eq!(h.err.text(), golden("interactive40_err"));
}

fn render_sample(h: &Harness) {
    let releases = base_releases();
    let rows = base_rows(&releases);
    let launch = launch(ConfigDefaults::default(), false, None);
    let library = LibraryScan::new(None, None);
    h.ui.render_results(&Listing {
        rows: &rows,
        query: "movie",
        browse: false,
        launch: &launch,
        results: &counts(5, 5, 5, &[]),
        matched_indexers: None,
        library: &library,
    })
    .unwrap();
    h.ui.warning("careful").unwrap();
}

/// Whether any SGR sequence sets a foreground color (30–39).
fn colored(output: &str) -> bool {
    output.split("\x1b[").skip(1).any(|sgr| {
        let codes = sgr.split('m').next().unwrap_or("");
        codes
            .split(';')
            .any(|code| code.len() == 2 && code.starts_with('3'))
    })
}

/// Each visible character with the SGR attributes in force for it, as
/// `c[1;36]`; spaces show unstyled, since bold, dim, and foreground color
/// do not change how a space looks. Escape grouping is not compared.
fn styled_cells(output: &str) -> String {
    let mut active: BTreeSet<String> = BTreeSet::new();
    let mut shown = String::new();
    let mut rest = output;
    while let Some(c) = rest.chars().next() {
        if let Some(tail) = rest.strip_prefix("\x1b[") {
            let end = tail.find('m').expect("SGR");
            for code in tail[..end].split(';') {
                match code {
                    "" | "0" => active.clear(),
                    code => {
                        if code.starts_with('3') {
                            active.retain(|held| !held.starts_with('3'));
                        }
                        active.insert(code.to_owned());
                    }
                }
            }
            rest = &tail[end + 1..];
            continue;
        }
        shown.push(c);
        if !c.is_whitespace() && !active.is_empty() {
            let codes: Vec<_> = active.iter().cloned().collect();
            shown.push_str(&format!("[{}]", codes.join(";")));
        }
        rest = &rest[c.len_utf8()..];
    }
    shown
}

fn strip_sgr(output: &str) -> String {
    let mut plain = String::new();
    let mut rest = output;
    while let Some(start) = rest.find("\x1b[") {
        plain.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        let end = tail
            .find(|c: char| c.is_ascii_alphabetic())
            .map_or(tail.len(), |i| i + 1);
        rest = &tail[end..];
    }
    plain + rest
}

#[test]
fn color_follows_no_color_term_and_pipes() {
    let h = color_tty(&[("TERM", "xterm-256color"), ("NO_COLOR", "")]);
    render_sample(&h);
    assert!(colored(&h.out.text()), "empty NO_COLOR keeps color");
    assert!(colored(&h.err.text()));

    let h = color_tty(&[("TERM", "xterm-256color"), ("NO_COLOR", "1")]);
    render_sample(&h);
    assert!(!colored(&h.out.text()), "non-empty NO_COLOR");
    assert!(!colored(&h.err.text()));
    assert!(
        h.out.text().contains("\x1b[1m"),
        "attributes survive NO_COLOR"
    );

    let h = harness(
        TerminalEnv {
            stdout_tty: true,
            stderr_tty: true,
            vars: vars(&[("TERM", "xterm")]),
            ..Default::default()
        },
        true,
    );
    render_sample(&h);
    assert!(!colored(&h.out.text()), "--no-color");
    assert!(!colored(&h.err.text()));

    for env in [
        TerminalEnv {
            stdout_tty: true,
            stderr_tty: true,
            vars: vars(&[("TERM", "dumb")]),
            ..Default::default()
        },
        TerminalEnv {
            vars: vars(&[("TERM", "xterm")]),
            ..Default::default()
        },
    ] {
        let h = harness(env, false);
        render_sample(&h);
        assert!(!h.out.text().contains('\x1b'), "dumb terminals and pipes");
        assert!(!h.err.text().contains('\x1b'));
    }
}

#[test]
fn widths_follow_terminal_pipe_and_environment_rules() {
    let width = |stdout_tty: bool, pairs: &[(&str, &str)]| {
        harness(
            TerminalEnv {
                stdout_tty,
                terminal_columns: Some(columns(120)),
                vars: vars(pairs),
                ..Default::default()
            },
            false,
        )
        .ui
        .width()
    };
    assert_eq!(width(true, &[]), 120);
    assert_eq!(width(false, &[]), 200);
    assert_eq!(width(false, &[("COLUMNS", "100")]), 100);
    assert_eq!(width(true, &[("COLUMNS", "90")]), 90);
    // A dumb terminal is 80 wide unless both COLUMNS and LINES pin it.
    assert_eq!(width(true, &[("TERM", "dumb"), ("COLUMNS", "200")]), 80);
    assert_eq!(
        width(
            true,
            &[("TERM", "dumb"), ("COLUMNS", "200"), ("LINES", "40")]
        ),
        200
    );
    // A non-numeric COLUMNS falls back to the terminal's own size.
    assert_eq!(width(false, &[("COLUMNS", "wide")]), 120);
}

/// Extreme but valid environment sizes stay bounded and never panic.
#[tokio::test]
async fn extreme_widths_stay_bounded() {
    let releases = base_releases();
    let rows = base_rows(&releases);
    let launch = launch(ConfigDefaults::default(), false, None);
    let library = LibraryScan::new(None, None);
    let results = counts(5, 5, 5, &[]);
    for (columns, lines, stdout_tty, expected) in [
        ("0", None, true, 0),
        ("0", None, false, 0),
        ("1", Some("1"), true, 1),
        (
            "18446744073709551615",
            Some("18446744073709551615"),
            true,
            65_535,
        ),
        ("18446744073709551615", None, false, 65_535),
        (
            "99999999999999999999999",
            Some("99999999999999999999999"),
            true,
            120,
        ),
    ] {
        let mut pairs = vec![("COLUMNS", columns), ("TERM", "xterm")];
        pairs.extend(lines.map(|lines| ("LINES", lines)));
        let h = harness(
            TerminalEnv {
                stdin_tty: stdout_tty,
                stdout_tty,
                stderr_tty: stdout_tty,
                terminal_columns: Some(self::columns(120)),
                vars: vars(&pairs),
            },
            false,
        );
        assert_eq!(h.ui.width(), expected, "COLUMNS={columns}");
        let ui = &h.ui;
        ui.render_results(&Listing {
            rows: &rows,
            query: "movie",
            browse: false,
            launch: &launch,
            results: &results,
            matched_indexers: None,
            library: &library,
        })
        .unwrap();
        ui.render_selection_list(&rows).unwrap();
        ui.render_confirmation(&rows, &[0, 1, 2, 3, 4]).unwrap();
        ui.show_status("status").unwrap();
        ui.warning("a warning\nsecond line").unwrap();
        ui.spin(Activity::Browsing, async {}).await;
        let output = h.out.text() + &h.err.text();
        // A tiny listing: well under 1 MiB of styled cells per line.
        assert!(
            output.len() < 16 << 20,
            "COLUMNS={columns}: {} bytes",
            output.len()
        );
        let widest = strip_sgr(&output)
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0);
        assert!(widest <= expected.max(70), "COLUMNS={columns}: {widest}");
    }
}

#[test]
fn unpinned_terminal_widths_follow_resizes() {
    let current = Arc::new(std::sync::atomic::AtomicUsize::new(100));
    let probe: ColumnsProbe = {
        let current = current.clone();
        Arc::new(move || Some(current.load(std::sync::atomic::Ordering::Relaxed)))
    };
    let ui = |pairs: &[(&str, &str)], stdout_tty| {
        TerminalUi::with_env(
            false,
            false,
            &TerminalEnv {
                stdout_tty,
                terminal_columns: Some(probe.clone()),
                vars: vars(pairs),
                ..Default::default()
            },
            Box::new(io::sink()),
            Box::new(io::sink()),
        )
    };
    let (follows, pinned, dumb, piped) = (
        ui(&[], true),
        ui(&[("COLUMNS", "70")], true),
        ui(&[("TERM", "dumb")], true),
        ui(&[], false),
    );
    current.store(50, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(follows.width(), 50);
    assert_eq!(pinned.width(), 70);
    assert_eq!(dumb.width(), 80);
    assert_eq!(piped.width(), 200);
    // A terminal reporting no size falls back to 80.
    current.store(0, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(follows.width(), 80);
}

/// Every styled span, with and without `NO_COLOR`, against the reference.
#[test]
fn styled_output_matches_the_reference() {
    let releases = base_releases();
    let rows = base_rows(&releases);
    let unflagged: Vec<_> = rows
        .iter()
        .map(|row| DisplayRow {
            suspect: None,
            ..row.clone()
        })
        .collect();
    let show = [release(
        "Show.S01.1080p.WEB-DL.ENG-GRP",
        "Idx",
        ReleaseProtocol::Torrent,
        Some(50),
        Some(1_500_000_000),
        None,
        None,
        true,
    )];
    let show_rows = [DisplayRow {
        release: &show[0],
        library_match: None,
        suspect: None,
    }];
    let library = LibraryScan::new(None, None);
    let any = launch(
        ConfigDefaults {
            protocol_filter: Some(ProtocolFilter::Any),
            ..Default::default()
        },
        false,
        None,
    );
    let active = launch(
        ConfigDefaults {
            resolution: Some(["1080p".into(), "2160p".into()].into()),
            english_only: Some(true),
            hide_suspect: Some(false),
            max_size_bytes: Some(4_831_838_208),
            categories: Some(vec![5000, 2000]),
            min_seeders: Some(1234),
            ..Default::default()
        },
        false,
        Some(KindFilter::Packs),
    );
    let browse = launch(
        ConfigDefaults {
            categories: Some(vec![2000]),
            ..Default::default()
        },
        true,
        None,
    );
    let indexers = [IndexerRef {
        indexer_id: 1,
        name: "Alpha".into(),
        enabled: true,
    }];
    use ExclusionReason::*;
    for (name, no_color) in [("styled_color", ""), ("styled_nocolor", "1")] {
        let h = harness(
            TerminalEnv {
                stdin_tty: true,
                stdout_tty: true,
                stderr_tty: true,
                terminal_columns: Some(columns(80)),
                vars: vars(&[("TERM", "xterm"), ("NO_COLOR", no_color)]),
            },
            false,
        );
        let ui = &h.ui;
        let listing = |rows, query, browse, launch, results, matched_indexers| Listing {
            rows,
            query,
            browse,
            launch,
            results,
            matched_indexers,
            library: &library,
        };
        let five = counts(5, 5, 5, &[]);
        let none = counts(0, 0, 0, &[]);
        ui.render_results(&listing(&rows, "movie", false, &any, &five, None))
            .unwrap();
        let full = counts(
            1500,
            1400,
            1300,
            &[(Suspect, 1), (English, 1001), (Kind, 1), (Resolution, 2)],
        );
        ui.render_results(&listing(
            &show_rows,
            "Show",
            false,
            &active,
            &full,
            Some(&indexers),
        ))
        .unwrap();
        ui.render_results(&listing(&[], "", true, &browse, &none, None))
            .unwrap();
        ui.render_selection_list(&unflagged).unwrap();
        ui.invalid_selection("bad value").unwrap();
        ui.render_confirmation(&unflagged, &[0, 1, 2, 3, 4])
            .unwrap();
        ui.cancelled().unwrap();
        ui.grab_succeeded(1, &releases[0]).unwrap();
        ui.grab_failed(2, &releases[1], "outcome is unknown")
            .unwrap();
        for (requested, attempted, succeeded, skipped, shared) in [(3, 2, 1, 1, 1), (1, 1, 1, 0, 0)]
        {
            ui.final_summary(&GrabSummary {
                requested,
                attempted,
                succeeded,
                skipped,
                shared,
            })
            .unwrap();
        }
        ui.show_status("on disk").unwrap();
        ui.warning("careful\nsecond").unwrap();
        ui.error("bad thing").unwrap();
        for (actual, expected) in [
            (h.out.text(), golden(name)),
            (h.err.text(), golden(&format!("{name}_err"))),
        ] {
            let (actual, expected) = (styled_cells(&actual), styled_cells(&expected));
            for (line, (actual, expected)) in actual.lines().zip(expected.lines()).enumerate() {
                assert_eq!(actual, expected, "{name} line {}", line + 1);
            }
            assert_eq!(actual.lines().count(), expected.lines().count(), "{name}");
        }
    }
}

#[test]
fn prompting_needs_both_terminals_and_no_json() {
    let ui = |stdin_tty, stdout_tty, json| {
        TerminalUi::with_env(
            false,
            json,
            &TerminalEnv {
                stdin_tty,
                stdout_tty,
                ..Default::default()
            },
            Box::new(io::sink()),
            Box::new(io::sink()),
        )
    };
    assert!(ui(true, true, false).can_prompt());
    assert!(ui(true, true, true).is_interactive());
    assert!(!ui(true, true, true).can_prompt());
    assert!(!ui(false, true, false).is_interactive());
    assert!(!ui(true, false, false).can_prompt());
    let error = ui(false, true, false).confirm().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}

struct ClosedPipe;
impl Write for ClosedPipe {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}

#[test]
fn a_closed_pipe_is_an_error_not_a_panic() {
    let ui = TerminalUi::with_env(
        false,
        false,
        &TerminalEnv::default(),
        Box::new(ClosedPipe),
        Box::new(ClosedPipe),
    );
    let releases = base_releases();
    let rows = base_rows(&releases);
    let launch = launch(ConfigDefaults::default(), false, None);
    let library = LibraryScan::new(None, None);
    let listing = Listing {
        rows: &rows,
        query: "movie",
        browse: false,
        launch: &launch,
        results: &counts(5, 5, 5, &[]),
        matched_indexers: None,
        library: &library,
    };
    for result in [
        ui.render_results(&listing),
        ui.render_confirmation(&rows, &[0]),
        ui.warning("w"),
        ui.message("m"),
    ] {
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
    }
}

#[test]
fn message_lines_are_sanitized_but_keep_their_spacing() {
    let h = plain(80, true, false);
    h.ui.message("a  b\x1b[2J\nsecond\tline").unwrap();
    assert_eq!(h.out.text(), "a  b [2J\nsecond  line\n");
}

#[tokio::test]
async fn spinner_runs_only_on_an_interactive_stdout() {
    let work = || async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        7
    };
    let h = color_tty(&[("TERM", "xterm")]);
    assert_eq!(h.ui.spin(Activity::Searching("movie"), work()).await, 7);
    let shown = h.out.text();
    assert!(colored(&shown));
    let plain = strip_sgr(&shown);
    assert!(
        plain.contains("⠋ Searching Prowlarr for “movie”…"),
        "{plain:?}"
    );
    // The cursor is never hidden, so an interrupt cannot leave it hidden.
    assert!(!shown.contains("\x1b[?25"), "{shown:?}");
    assert!(shown.ends_with("\r\x1b[2K"), "{shown:?}");

    for env in [
        TerminalEnv {
            stdout_tty: true,
            vars: vars(&[("TERM", "dumb")]),
            ..Default::default()
        },
        TerminalEnv {
            stdout_tty: true,
            vars: vars(&[("TERM", "xterm"), ("TTY_INTERACTIVE", "0")]),
            ..Default::default()
        },
        // Spinners need a terminal stdout even when interactivity is forced.
        TerminalEnv {
            vars: vars(&[("TTY_INTERACTIVE", "1"), ("FORCE_COLOR", "1")]),
            ..Default::default()
        },
        TerminalEnv::default(),
    ] {
        let h = harness(env, false);
        assert_eq!(h.ui.spin(Activity::Grabbing(2), work()).await, 7);
        assert_eq!(h.out.text(), "");
    }
}

// ── Prompts on a real pseudo-terminal ────────────────────────────────────

#[cfg(unix)]
mod pty {
    use super::*;
    use nix::pty::{Winsize, openpty};
    use std::fs::File;
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration as StdDuration, Instant};

    const CHILD: &str = "FIND_TORRENT_PROMPT_CHILD";

    /// Runs inside the child process. `prompts`: two selection prompts and
    /// a confirmation, reporting each answer. `width`: the listing width
    /// before and after a line of input, across which the test resizes.
    #[test]
    fn prompt_child() {
        let Some(mode) = std::env::var_os(CHILD) else {
            return;
        };
        let ui = TerminalUi::new(false, false);
        assert!(ui.can_prompt());
        if mode == "width" {
            println!("WIDTH {}", ui.width());
            let _ = ui.ask_selection(5).unwrap();
            println!("WIDTH {}", ui.width());
            println!("RESULT");
            return;
        }
        let first = ui.ask_selection(5);
        if let Err(error) = &first {
            println!("RESULT {:?}", error.kind());
            return;
        }
        let second = ui.ask_selection(5).unwrap();
        let confirm = ui.confirm().unwrap();
        println!("RESULT {:?} {second:?} {confirm:?}", first.unwrap());
    }

    struct Session {
        writer: File,
        output: Arc<Mutex<Vec<u8>>>,
        child: std::process::Child,
    }

    impl Session {
        fn start(vars: &[(&str, &str)], prequeued: &str) -> Self {
            Self::start_mode("prompts", vars, prequeued)
        }

        /// The child sees only `vars` (and the mode), never the developer's
        /// own color or width settings.
        fn start_mode(mode: &str, vars: &[(&str, &str)], prequeued: &str) -> Self {
            let size = Winsize {
                ws_row: 24,
                ws_col: 100,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            let pty = openpty(Some(&size), None).unwrap();
            let mut writer = File::from(pty.master);
            writer.write_all(prequeued.as_bytes()).unwrap();
            let slave = File::from(pty.slave);
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "pty::prompt_child",
                    "--exact",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(CHILD, mode)
                .envs(vars.iter().copied())
                .stdin(Stdio::from(slave.try_clone().unwrap()))
                .stdout(Stdio::from(slave.try_clone().unwrap()))
                .stderr(Stdio::from(slave))
                .spawn()
                .unwrap();
            let output = Arc::new(Mutex::new(Vec::new()));
            let mut reader = writer.try_clone().unwrap();
            let sink = output.clone();
            std::thread::spawn(move || {
                let mut chunk = [0; 4096];
                while let Ok(n) = reader.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    sink.lock().unwrap().extend_from_slice(&chunk[..n]);
                }
            });
            Self {
                writer,
                output,
                child,
            }
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
        }

        /// Wait until `needle` has appeared `count` times.
        fn wait_for(&self, needle: &str, count: usize) {
            let deadline = Instant::now() + StdDuration::from_secs(20);
            while self.text().matches(needle).count() < count {
                assert!(
                    Instant::now() < deadline,
                    "no {needle:?} in {:?}",
                    self.text()
                );
                std::thread::sleep(StdDuration::from_millis(20));
            }
        }

        /// Send keys once the `count`th `prompt` is up.
        fn answer(&mut self, prompt: &str, count: usize, keys: &str) {
            self.wait_for(prompt, count);
            // Let the editor take the terminal before typing.
            std::thread::sleep(StdDuration::from_millis(100));
            self.writer.write_all(keys.as_bytes()).unwrap();
        }

        fn finish(mut self) -> String {
            self.wait_for("RESULT", 1);
            assert!(self.child.wait().unwrap().success(), "{}", self.text());
            self.text()
        }
    }

    const SELECT: &str = "Select releases to grab";
    const PROCEED: &str = "Proceed?";
    const LEFT: &str = "\x1b[D";
    const RIGHT: &str = "\x1b[C";
    const UP: &str = "\x1b[A";
    const DELETE: &str = "\x1b[3~";

    fn edited(vars: &[(&str, &str)]) -> String {
        let mut session = Session::start(vars, "");
        // 1-3,5 → (4 left, backspace) -3,5 → x-3,5 → (2 right, delete) x-35
        session.answer(
            SELECT,
            1,
            &format!("1-3,5{LEFT}{LEFT}{LEFT}{LEFT}\x7fx{RIGHT}{RIGHT}{DELETE}\r"),
        );
        // Recall it, then edit both ends: Ctrl-A y, Ctrl-E z.
        session.answer(SELECT, 2, &format!("{UP}\x01y\x05z\r"));
        session.answer(PROCEED, 1, "y\r");
        session.finish()
    }

    /// The reference (libedit through Python's readline) gives the same
    /// answers on both terminals.
    #[test]
    fn prompts_edit_lines_and_recall_history_on_every_terminal() {
        for vars in [
            &[("TERM", "xterm")][..],
            &[("TERM", "dumb")],
            &[("TERM", "xterm"), ("TTY_COMPATIBLE", "0")],
        ] {
            let output = edited(vars);
            assert!(
                output.contains(r#"RESULT Some("x-35") Some("yx-35z") Proceed"#),
                "{vars:?}: {output:?}"
            );
        }
    }

    #[test]
    fn insertion_mid_line_and_recall_match_the_reference() {
        for term in ["xterm", "dumb"] {
            let mut session = Session::start(&[("TERM", term)], "");
            session.answer(SELECT, 1, &format!("15{LEFT}2\r"));
            session.answer(SELECT, 2, &format!("{UP}\r"));
            session.answer(PROCEED, 1, "y\r");
            let output = session.finish();
            assert!(
                output.contains(r#"RESULT Some("125") Some("125") Proceed"#),
                "{term}: {output:?}"
            );
            // libedit's redraw on both terminals: reprint and back up.
            assert!(output.contains("15\x082"), "{term}: {output:?}");
        }
    }

    #[test]
    fn input_wrapping_past_the_margin_edits_in_place() {
        let mut session = Session::start(&[("TERM", "xterm")], "");
        let long = "1".repeat(60);
        session.answer(SELECT, 1, &format!("{long}\x01,{}2\r", RIGHT.repeat(60)));
        session.answer(SELECT, 2, "\r");
        session.answer(PROCEED, 1, "n\r");
        let output = session.finish();
        assert!(
            output.contains(&format!(r#"RESULT Some(",{long}2") None Cancel"#)),
            "{output:?}"
        );
        // Home crossed back to the prompt's row with relative movement.
        assert!(output.contains("\x1b[1A\r\x1b[69C"), "{output:?}");
    }

    /// Prompt attributes survive `NO_COLOR` as in the reference, and vanish
    /// where escapes are off.
    #[test]
    fn prompts_are_styled_like_the_reference() {
        const STYLED: &str = "\x1b[1mSelect releases to grab\x1b[0m\x1b[1;2m (1-5, ranges or 'all'; Enter or q exits): \x1b[0m";
        for (vars, styled) in [
            (&[("TERM", "xterm")][..], true),
            (&[("TERM", "xterm"), ("NO_COLOR", "1")], true),
            (&[("TERM", "xterm"), ("TTY_COMPATIBLE", "0")], false),
            (&[("TERM", "dumb")], false),
        ] {
            let output = Session::start(vars, "\x04\x04\x04").finish();
            assert_eq!(output.contains(STYLED), styled, "{vars:?}: {output:?}");
            assert!(output.contains("RESULT None None Cancel"), "{output:?}");
            if !styled {
                assert!(!output.contains('\x1b'), "{vars:?}: {output:?}");
            }
        }
    }

    #[test]
    fn typed_ahead_answers_carry_across_prompts() {
        for term in ["dumb", "xterm"] {
            let session = Session::start(&[("TERM", term)], "zzz\n2\nmaybe\ny\n");
            let output = session.finish();
            assert!(
                output.contains(r#"RESULT Some("zzz") Some("2") Proceed"#),
                "{term}: {output}"
            );
            assert!(output.contains("Enter y to proceed, e to edit, or n to cancel."));
        }
    }

    #[test]
    fn end_of_input_leaves_every_prompt() {
        let mut session = Session::start(&[("TERM", "dumb")], "\x04");
        session.answer(SELECT, 2, "\x04");
        session.answer(PROCEED, 1, "\x04");
        let output = session.finish();
        assert!(output.contains("RESULT None None Cancel"), "{output}");
    }

    #[test]
    fn interrupt_is_reported_to_the_caller() {
        let mut session = Session::start(&[("TERM", "xterm")], "");
        session.answer(SELECT, 1, "12\x03");
        let output = session.finish();
        assert!(output.contains("RESULT Interrupted"), "{output:?}");
    }

    #[test]
    fn listing_width_follows_a_terminal_resize() {
        let mut session = Session::start_mode("width", &[("TERM", "xterm")], "");
        session.wait_for(SELECT, 1);
        rustix::termios::tcsetwinsize(
            &session.writer,
            rustix::termios::Winsize {
                ws_row: 24,
                ws_col: 50,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )
        .unwrap();
        session.answer(SELECT, 1, "\r");
        let output = session.finish();
        assert!(output.contains("WIDTH 100"), "{output:?}");
        assert!(output.contains("WIDTH 50"), "{output:?}");
    }
}
