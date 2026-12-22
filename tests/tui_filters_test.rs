//! Keyboard, painted-screen and wire contracts for local filters and recall.
mod tui_harness;

use crossterm::event::KeyCode::{Down, Enter, Esc, Tab, Up};
use std::{fs, time::Duration};
use trova::{models::ProtocolFilter, titles::KindFilter};
use tui_harness::{
    TuiDriver, fixtures,
    server::{FakeProwlarr, Gate},
};

/// The persisted history file: a JSON array of queries, oldest first.
fn saved_history(path: &std::path::Path) -> Vec<String> {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn assert_shows(screen: &str, needles: &[&str]) {
    for needle in needles {
        assert!(screen.contains(needle), "missing {needle:?}:\n{screen}");
    }
}

fn edit(driver: &mut TuiDriver, value: &str) {
    driver.press_ctrl('u');
    driver.paste(value);
}

fn search(driver: &mut TuiDriver, query: &str) {
    driver.press_char('/');
    edit(driver, query);
    driver.press(Enter);
}

fn browse(driver: &mut TuiDriver, categories: &str) {
    driver.press_char('b');
    edit(driver, categories);
    driver.press(Enter);
}

#[tokio::test]
async fn heading_distinguishes_title_preference_from_explicit_quality() {
    let fake = FakeProwlarr::start().await;
    let setup = || {
        TuiDriver::builder(&fake.url)
            .query("Movie (2012)")
            .no_color(true)
            .size(100, 30)
    };
    let mut automatic = setup().build();
    let screen = automatic.wait_loaded().await;
    assert_shows(&screen, &["s title match + quality"]);
    assert!(screen.find("Movie.2012").unwrap() < screen.find("Flagged.Film").unwrap());
    assert_eq!(fake.search_queries(), ["Movie (2012)"]);
    let mut explicit = setup().sort(trova::models::SortOrder::Quality).build();
    let screen = explicit.wait_loaded().await;
    assert_shows(&screen, &["s quality"]);
    assert!(screen.find("Flagged.Film").unwrap() < screen.find("Movie.2012").unwrap());
}

#[tokio::test]
async fn choosing_the_automatic_sort_explicitly_and_resetting_rerank_without_refetch() {
    let fake = FakeProwlarr::start().await;
    {
        let mut state = fake.lock();
        state.indexer_payload = Some(serde_json::json!([
            {"id": 1, "name": "One", "enable": true}
        ]));
        state.search_payloads.insert(
            "1".into(),
            serde_json::json!([
                {"title":"Alpha.2160p.FRENCH","protocol":"torrent","indexerId":1,"seeders":50},
                {"title":"Beta.1080p","protocol":"torrent","indexerId":1,"seeders":6}
            ]),
        );
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("Film")
        .english_only(false)
        .no_color(true)
        .build();
    let automatic = driver.wait_loaded().await;
    let before = fake.raw_search_calls();
    assert_eq!(before.len(), 1);
    let english_first = |screen: &str| {
        assert_shows(screen, &["Beta", "Alpha"]);
        screen.find("Beta").unwrap() < screen.find("Alpha").unwrap()
    };
    assert!(english_first(&automatic));
    // Accepting the already-highlighted quality sort is still an explicit choice.
    driver.press_char('f');
    for _ in 0..3 {
        driver.press(Tab);
    }
    driver.press(Enter);
    driver.press(Enter);
    driver.press(Esc);
    assert!(!english_first(&driver.paint()));
    driver.press_char('0');
    assert!(english_first(&driver.paint()));
    for _ in 0..4 {
        driver.press_char('s');
    }
    let season = driver.paint();
    assert_shows(&season, &["s season"]);
    assert!(!english_first(&season));
    driver.press_char('s');
    let explicit = driver.paint();
    assert_shows(&explicit, &["s quality"]);
    assert!(!english_first(&explicit));
    driver.press_char('0');
    let reset = driver.wait_loaded().await;
    assert_shows(&reset, &["s quality", "filters reset"]);
    assert!(english_first(&reset));
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn default_and_launch_chips_track_live_protocol() {
    let fake = FakeProwlarr::start().await;
    let mut plain = TuiDriver::builder(&fake.url)
        .query("movie")
        .default_hide_in_library()
        .build();
    let default_screen = plain.wait_loaded().await;
    assert_shows(&default_screen, &["p torrent", "seed ≥ 5", "English only"]);
    let mut changed = TuiDriver::builder(&fake.url)
        .query("movie")
        .default_hide_in_library()
        .protocol(ProtocolFilter::Any)
        .min_seeders(20)
        .max_size_bytes(2 << 30)
        .build();
    let changed_screen = changed.wait_loaded().await;
    for chip in ["p any", "seed ≥ 20", "size ≤ 2.00 GiB"] {
        assert!(!default_screen.contains(chip), "{default_screen}");
        assert_shows(&changed_screen, &[chip]);
    }
    let before = fake.raw_search_calls();
    changed.press_char('p');
    changed.press_char('p');
    let screen = changed.paint();
    assert_shows(&screen, &["seed ≥ 20", "size ≤ 2.00 GiB"]);
    assert!(!screen.contains("p any"), "{screen}");
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn no_replies_offer_a_new_search_instead_of_local_filter_fixes() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("nothing")
        .size(80, 20)
        .build();
    let screen = driver
        .until("empty search landed", |s| {
            s.contains("no usable releases returned")
        })
        .await;
    assert_shows(
        &screen,
        &[
            "no usable releases returned",
            "try another query",
            "repeat this search",
        ],
    );
    assert!(
        !screen.contains("min seeders") && !screen.contains("widen protocol"),
        "{screen}"
    );
    driver.press_char('/');
    let editing = driver.paint();
    assert!(!editing.contains("repeat this search"), "{editing}");
    assert_shows(&editing, &["Ctrl+G   back to result shortcuts"]);
}

#[tokio::test]
async fn protocol_hint_widens_in_one_press_and_vanishes_at_any() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .max_size_bytes(100)
        .build();
    let screen = driver.wait_loaded().await;
    assert_shows(
        &screen,
        &[
            "widen protocol (→ any)",
            "raise max size",
            "lower min seeders",
        ],
    );
    let before = fake.raw_search_calls();
    driver.press_char('p');
    let screen = driver.paint();
    assert_shows(&screen, &["p any", "raise max size"]);
    assert!(
        !screen.contains("widen protocol") && !screen.contains("cycle protocol"),
        "{screen}"
    );
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn season_filter_keeps_unmarked_releases_and_toggles_without_network() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("seasonfixture S11")
        .kind(KindFilter::All)
        .build();
    let screen = driver.wait_loaded().await;
    assert_shows(
        &screen,
        &[
            "S11E01",
            "Complete",
            "season 11",
            "2 of 4 shown │ 2 excluded: 2 other seasons",
        ],
    );
    assert!(
        !screen.contains("S12E01") && !screen.contains("S13E01"),
        "{screen}"
    );
    let before = fake.raw_search_calls();
    driver.press_char('t');
    assert_shows(
        &driver.paint(),
        &[
            "S11E01",
            "S12E01",
            "S13E01",
            "Complete",
            "all seasons",
            "showing every season",
        ],
    );
    driver.press_char('t');
    let screen = driver.paint();
    assert_shows(
        &screen,
        &[
            "S11E01",
            "Complete",
            "season 11 only",
            "2 of 4 shown │ 2 excluded: 2 other seasons",
        ],
    );
    assert!(
        !screen.contains("S12E01") && !screen.contains("S13E01"),
        "{screen}"
    );
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn season_empty_explains_recovery_without_blaming_the_library() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("seasononly13 S11")
        .kind(KindFilter::All)
        .hide_in_library(true)
        .build();
    let screen = driver.wait_loaded().await;
    assert_shows(&screen, &["none are season 11", "t   show every season"]);
    assert!(!screen.contains("already in the library"), "{screen}");
    let before = fake.raw_search_calls();
    driver.press_ctrl('f');
    edit(&mut driver, "Fixture");
    assert_shows(&driver.paint(), &["none are season 11"]);
    driver.press(Esc);
    driver.press_char('t');
    assert_shows(&driver.paint(), &["2 of 2", "S13E01"]);
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn browse_requires_categories_and_cancelled_switch_restores_browse_filters() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    driver.wait_loaded().await;
    let first = fake.raw_search_calls();
    driver.press_char('b');
    driver.press(Enter);
    assert_shows(&driver.paint(), &["movie", "browse requires categories"]);
    assert_eq!(fake.raw_search_calls(), first);
    driver.paste("movies");
    driver.press(Enter);
    driver.wait_loaded().await;
    let calls = fake.search_params();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1]["query"], [""]);
    assert_eq!(calls[1]["categories"], ["2000"]);
    driver.press_char('p');
    assert_shows(&driver.paint(), &["p any"]);
    search(&mut driver, "movie");
    let screen = driver.wait_loaded().await;
    assert!(
        !screen.contains("p any"),
        "search inherited browse preferences: {screen}"
    );
    browse(&mut driver, "movies");
    assert_shows(&driver.wait_loaded().await, &["p any"]);
    let before_switch = fake.raw_search_calls().len();
    let gate = Gate::new();
    fake.lock().search_gate = Some(gate.clone());
    search(&mut driver, "held replacement");
    driver
        .until("replacement search pending", |screen| {
            screen.contains("Esc cancels")
        })
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let started = fake.search_started.notified();
            if fake.raw_search_calls().len() >= before_switch + 2 {
                break;
            }
            started.await;
        }
    })
    .await
    .unwrap();
    let pending = driver.paint();
    assert!(!pending.contains("p any"), "{pending}");
    driver.press(Esc);
    gate.release();
    let restored = driver.wait_loaded().await;
    assert_shows(&restored, &["p any", "Browse: Movies"]);
    assert!(!restored.contains("held replacement"), "{restored}");
    assert_eq!(fake.raw_search_calls().len(), before_switch + 2);
}

#[tokio::test]
async fn slash_edits_query_but_control_f_filters_title_without_submitting() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("shared")
        .size(80, 24)
        .build();
    let screen = driver.wait_loaded().await;
    assert_shows(&screen, &["GRP1", "GRP2", "GRP3"]);
    let before = fake.raw_search_calls();
    driver.press_ctrl('f');
    driver.paste("GRP2");
    let screen = driver.paint();
    assert_shows(&screen, &["GRP2", "1 of 3"]);
    assert!(
        !screen.contains("GRP1") && !screen.contains("GRP3"),
        "{screen}"
    );
    edit(&mut driver, "missing");
    assert_shows(&driver.paint(), &["no rows match title “missing”"]);
    driver.press(Esc);
    driver.press_char('/');
    edit(&mut driver, "unsubmitted");
    assert_shows(
        &driver.paint(),
        &["unsubmitted", "no rows match title “missing”"],
    );
    driver.press(Esc);
    driver.press_char('0');
    assert_shows(&driver.paint(), &["GRP1", "GRP2", "GRP3", "3 of 3"]);
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn clear_picks_even_when_a_filter_hides_every_row() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("shared").build();
    driver.wait_loaded().await;
    let before = fake.raw_search_calls();
    driver.press_char(' ');
    assert_shows(&driver.paint(), &["1 picked"]);
    driver.press_ctrl('f');
    driver.paste("missing");
    let editing = driver.paint();
    assert_shows(&editing, &["no rows match title"]);
    assert!(!editing.contains("A to clear picks"), "{editing}");
    driver.press(Esc);
    let hidden = driver.paint();
    assert_shows(
        &hidden,
        &[
            "All picks hidden",
            "A to clear picks",
            "edit the title filter",
        ],
    );
    assert!(!hidden.contains("lower min seeders"), "{hidden}");
    driver.press_char('A');
    assert_shows(&driver.paint(), &["picks cleared"]);
    driver.press_char('0');
    let restored = driver.paint();
    assert_shows(&restored, &["3 of 3"]);
    assert!(
        !restored.contains("1 picked") && !restored.contains('▪'),
        "{restored}"
    );
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn numeric_drafts_retain_last_applied_values_and_error_precedence() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .min_seeders(20)
        .max_size_bytes(2 << 30)
        .build();
    driver.wait_loaded().await;
    let before = fake.raw_search_calls();
    driver.press_char('f');
    for _ in 0..6 {
        driver.press(Tab);
    }
    driver.paste("bad");
    assert_shows(
        &driver.paint(),
        &["min seeders:", "seed ≥ 20", "size ≤ 2.00 GiB"],
    );
    driver.press(Tab);
    driver.paste("7notavalidunit");
    let screen = driver.paint();
    assert_shows(&screen, &["min seeders:", "seed ≥ 20", "size ≤ 2.00 GiB"]);
    assert!(!screen.contains("max size:"), "{screen}");
    driver.send(tui_harness::shift_key(Tab));
    edit(&mut driver, "7");
    assert_shows(
        &driver.paint(),
        &["max size: unknown size unit", "seed ≥ 7", "size ≤ 2.00 GiB"],
    );
    driver.press(Esc);
    let closed = driver.paint();
    assert!(!closed.contains("max size:"), "{closed}");
    driver.press_char('f');
    for _ in 0..7 {
        driver.press(Tab);
    }
    assert_shows(&driver.paint(), &["2G"]);
    edit(&mut driver, "1073741825B");
    driver.press(Esc);
    driver.press_char('f');
    assert_shows(&driver.paint(), &["1073741825B"]);
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn disabled_history_remembers_session_but_never_reads_or_writes_disk() {
    let fake = FakeProwlarr::start().await;
    for existing in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("state");
        let path = dir.join("history");
        let bytes = br#"["private old query"]"#;
        if existing {
            fs::create_dir(&dir).unwrap();
            fs::write(&path, bytes).unwrap();
        }
        let mut driver = TuiDriver::builder(&fake.url)
            .history_disabled(Some(path.clone()))
            .build();
        driver.press_ctrl('r');
        assert_shows(&driver.paint(), &["query history is empty"]);
        driver.type_text("movie");
        driver.press(Enter);
        driver.wait_loaded().await;
        driver.press_ctrl('r');
        let picker = driver.paint();
        assert_shows(&picker, &["movie", "Search history"]);
        assert!(!picker.contains("private old query"), "{picker}");
        driver.press(Esc);
        driver.press_char('q');
        drop(driver);
        if existing {
            assert_eq!(fs::read(&path).unwrap(), bytes);
        } else {
            assert!(!dir.exists());
        }
    }
}

#[tokio::test]
async fn history_picker_casefolds_filters_and_restores_the_exact_draft_on_cancel() {
    let fake = FakeProwlarr::start().await;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("history");
    fs::write(
        &path,
        br#"["movie", "Die Stra\u00dfe", "strasse film", "other [bold]"]"#,
    )
    .unwrap();
    let mut driver = TuiDriver::builder(&fake.url).history(path.clone()).build();
    driver.paste(" STRASSE ");
    driver.press_ctrl('r');
    let picker = driver.paint();
    assert_shows(&picker, &["STRASSE", "strasse film", "Die Straße"]);
    assert!(
        picker.find("strasse film").unwrap() < picker.find("Die Straße").unwrap(),
        "{picker}"
    );
    assert!(!picker.contains("other [bold]"), "{picker}");
    driver.press(Down);
    driver.press(Up);
    driver.press_ctrl('n');
    driver.press_ctrl('p');
    driver.press(Esc);
    driver.press_char('x');
    assert_shows(&driver.paint(), &[" STRASSE x"]);
    assert!(fake.raw_search_calls().is_empty());
    driver.press_ctrl('r');
    edit(&mut driver, "miss");
    driver.press(Enter);
    assert_shows(&driver.paint(), &["no matching queries"]);
    assert!(fake.raw_search_calls().is_empty());
    edit(&mut driver, "OVI");
    driver.press(Enter);
    driver.wait_loaded().await;
    assert_eq!(fake.search_queries(), ["movie"]);
    driver.press_ctrl('r');
    assert_shows(&driver.paint(), &["other [bold]"]);
    driver.press(Tab);
    driver.press(Down);
    driver.press(Enter);
    driver.wait_loaded().await;
    assert_eq!(fake.search_queries(), ["movie", "other [bold]"]);
    driver.press_char('q');
    drop(driver);
    assert_eq!(saved_history(&path).last().unwrap(), "other [bold]");
    let mut fresh = TuiDriver::builder(&fake.url).history(path).build();
    fresh.press(Up);
    assert_shows(&fresh.paint(), &["other [bold]"]);
    assert_eq!(fake.search_queries(), ["movie", "other [bold]"]);
}

#[tokio::test]
async fn simultaneous_sessions_sharing_state_both_persist_in_recency_order() {
    let fake = FakeProwlarr::start().await;
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("trova/history");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, br#"["older"]"#).unwrap();
    let mut a = TuiDriver::builder(&fake.url).history(path.clone()).build();
    let mut b = TuiDriver::builder(&fake.url).history(path.clone()).build();
    search(&mut a, "First");
    a.wait_loaded().await;
    a.press_char('q');
    drop(a);
    search(&mut b, "Second");
    b.wait_loaded().await;
    b.press_char('q');
    drop(b);
    assert_eq!(saved_history(&path), ["older", "First", "Second"]);
}

#[tokio::test]
async fn shared_titles_remain_identifiable_through_mark_repaints() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("shared")
        .size(80, 24)
        .build();
    let loaded = driver.wait_loaded().await;
    let titles = [
        "Fixture Show 2024 S01E01 WEB-DL x264-GRP1",
        "Fixture Show 2024 S01E02 WEB-DL x264-GRP2",
        "Fixture Show 2024 S01E03 WEB-DL x264-GRP3",
    ];
    assert_shows(&loaded, &titles);
    for key in [' ', 'a', 'A'] {
        driver.press_char(key);
        let frame = driver.paint();
        assert_shows(&frame, &titles);
    }
    driver.press_char('g');
    driver.press(Enter);
    let full = "Fixture Show 2024 S01E01 1080p WEB-DL x264-GRP1";
    assert_shows(&driver.paint(), &[full]);
    driver.press(Enter);
    driver.press_char(' ');
    driver.press_char('d');
    assert_shows(&driver.paint(), &[full]);
    driver.press(Esc);
    assert!(fake.posts().is_empty());
    driver.confirm_grab();
    let complete = driver
        .until("grab applied", |screen| {
            screen.contains("1 grabbed") && !screen.contains("Grab complete")
        })
        .await;
    assert_shows(&complete, &titles);
    assert_eq!(fake.posts()[0]["guid"], "magnet:?xt=urn:btih:SHAR1");
    assert_eq!(fake.posts().len(), 1);
    driver.press_ctrl('f');
    driver.paste("GRP2");
    let one = driver.paint();
    assert_shows(&one, &[titles[1]]);
    assert_eq!(one.matches("S01E02").count(), 1, "{one}");
}

#[tokio::test]
async fn shared_prefix_is_not_stripped_when_rows_differ_or_would_blank() {
    let fake = FakeProwlarr::start().await;
    for (query, first, second) in [
        ("unshared", "Fixture Show 2024 S01E01", "Another Thing 1999"),
        (
            "prefixonly",
            "Fixture Show 2024 WEB-DL-GRP",
            "Fixture Show 2024",
        ),
    ] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query(query)
            .size(80, 24)
            .build();
        let shown = driver.wait_loaded().await;
        assert!(shown.lines().any(|line| line.contains(first)), "{shown}");
        assert!(
            shown
                .lines()
                .any(|line| line.contains(second) && !line.contains(first)),
            "{shown}"
        );
    }
}

#[tokio::test]
async fn kind_filter_cycles_from_all_to_packs_and_episodes_with_local_counts() {
    let fake = FakeProwlarr::start().await;
    for width in [80, 110, 160] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("kindfixture")
            .size(width, 40)
            .build();
        let loaded = driver.wait_loaded().await;
        assert_shows(&loaded, &["4 of 4", "S01–03", "S01E01–02", "S01E05"]);
        let before = fake.raw_search_calls();
        driver.press_char('m');
        let packs = driver.paint();
        assert_shows(
            &packs,
            &[
                "3 of 4",
                "1 excluded: 1 episode",
                "packs",
                "S01–03",
                "S01E01–02",
            ],
        );
        assert!(!packs.contains("S01E05"), "{packs}");
        driver.press_char('m');
        let episodes = driver.paint();
        assert_shows(&episodes, &["3 of 4", "1 excluded: 1 pack", "S01E05"]);
        assert!(!episodes.contains("S01–03"), "{episodes}");
        driver.press_char('m');
        assert_shows(&driver.paint(), &["4 of 4", "S01–03", "S01E05"]);
        assert_eq!(fake.raw_search_calls(), before);
    }
}

#[tokio::test]
async fn choosing_the_current_kind_pins_it_across_searches_until_reset() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("kindfixture S01")
        .build();
    assert_shows(&driver.wait_loaded().await, &["m packs", "3 of 4"]);
    driver.press_char('f');
    for _ in 0..4 {
        driver.press(Tab);
    }
    driver.press(Enter);
    driver.press(Enter);
    driver.press(Esc);
    search(&mut driver, "kindfixture");
    assert_shows(&driver.wait_loaded().await, &["m packs", "3 of 4"]);
    driver.press_char('0');
    assert_shows(&driver.paint(), &["4 of 4", "S01E05"]);
    assert_eq!(fake.search_queries(), ["kindfixture S01", "kindfixture"]);
}

#[tokio::test]
async fn automatic_packs_keep_ambiguous_runs_but_episode_queries_allow_episodes() {
    let fake = FakeProwlarr::start().await;
    for (query, kind, count) in [
        ("moreepisodes S01", "m packs", "4 of 4"),
        ("kindfixture.S01.Episode.05", "S01E05", "4 of 4"),
        ("kindfixture S01", "m packs", "3 of 4"),
    ] {
        let mut driver = TuiDriver::builder(&fake.url).query(query).build();
        let screen = driver.wait_loaded().await;
        assert_shows(&screen, &[kind, count]);
    }
    for explicit in [false, true] {
        let mut builder = TuiDriver::builder(&fake.url).query("shared S01");
        if explicit {
            builder = builder.kind(KindFilter::Packs);
        }
        let mut driver = builder.build();
        let screen = driver.wait_loaded().await;
        assert_shows(&screen, &["m cycles packs"]);
        let before = fake.raw_search_calls();
        driver.press_char('m');
        assert_shows(&driver.paint(), &["3 of 3", "S01E01", "S01E02", "S01E03"]);
        assert_eq!(fake.raw_search_calls(), before);
    }
}

#[tokio::test]
async fn resolution_launch_set_and_cycle_recover_cached_rows() {
    let fake = FakeProwlarr::start().await;
    for width in [80, 120] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("resolutionfixture")
            .resolutions(&["2160p", "1080p"])
            .size(width, 32)
            .build();
        let screen = driver.wait_loaded().await;
        let resolution_chip = |screen: &str, value: &str| {
            assert!(
                screen
                    .lines()
                    .any(|line| line.contains("seed ≥") && line.contains(value)),
                "{screen}"
            );
        };
        resolution_chip(&screen, "2160p,1080p");
        assert_shows(&screen, &["2 of 4"]);
        let before = fake.raw_search_calls();
        driver.press_char('f');
        for _ in 0..5 {
            driver.press(Tab);
        }
        driver.press(Enter);
        assert_shows(&driver.paint(), &["2160p,1080p", "all", "SD"]);
        driver.press(Esc);
        driver.press(Esc);
        for resolution in ["2160p", "1080p", "720p"] {
            driver.press_char('v');
            let screen = driver.paint();
            resolution_chip(&screen, resolution);
            assert_shows(&screen, &["1 of 4"]);
        }
        driver.press_char('v');
        assert_shows(&driver.paint(), &["other resolutions hidden"]);
        driver.press_char('v');
        assert_shows(&driver.paint(), &["4 of 4"]);
        driver.press_char('0');
        let reset = driver.paint();
        resolution_chip(&reset, "2160p,1080p");
        assert_shows(&reset, &["2 of 4"]);
        assert_eq!(fake.raw_search_calls(), before);
    }
}

#[tokio::test]
async fn library_hide_changes_browse_ownership_cue_without_fetching() {
    let fake = FakeProwlarr::start().await;
    let temp = tempfile::tempdir().unwrap();
    fixtures::make_library(temp.path());
    let mut driver = TuiDriver::builder(&fake.url)
        .browse(true)
        .categories(&[2000])
        .library_root(temp.path())
        .build();
    let shown = driver
        .until("browse library cue", |s| s.contains("owned — l hides them"))
        .await;
    assert_shows(&shown, &["Flagged.Film", "◆"]);
    let before = fake.raw_search_calls();
    driver.press_char('l');
    let hidden = driver.paint();
    assert_shows(&hidden, &["1 owned"]);
    assert!(
        !hidden.contains("Flagged.Film") && !hidden.contains("owned — l hides them"),
        "{hidden}"
    );
    driver.press_char('l');
    assert_shows(&driver.paint(), &["Flagged.Film", "owned — l hides them"]);
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn english_only_and_suspect_toggle_locally() {
    let fake = FakeProwlarr::start().await;
    let mut language = TuiDriver::builder(&fake.url)
        .query("languages")
        .size(160, 30)
        .build();
    language.wait_loaded().await;
    let screen = language.paint();
    assert_shows(&screen, &["3 of 4", "1 foreign", "e English"]);
    assert!(!screen.contains("HINDI-GRP"), "{screen}");
    let before = fake.raw_search_calls();
    language.press_char('e');
    assert_shows(
        &language.paint(),
        &["4 of 4", "HINDI-GRP", "showing foreign"],
    );
    language.press_char('e');
    assert!(!language.paint().contains("HINDI-GRP"));
    assert_eq!(fake.raw_search_calls(), before);

    let mut suspect = TuiDriver::builder(&fake.url)
        .query("VisionQuest")
        .tvmaze(fake.tvmaze_url())
        .size(160, 30)
        .build();
    let screen = suspect
        .until("schedule classified suspects", |s| s.contains("3 suspect"))
        .await;
    assert_shows(&screen, &["2 of 5", "Rewind", "x hide suspect"]);
    let before = fake.raw_search_calls();
    assert_eq!(fake.tvmaze_calls().len(), 1);
    suspect.press_char('x');
    assert_shows(
        &suspect.paint(),
        &["5 of 5", "3 suspect shown", "showing suspect"],
    );
    suspect.press_char('x');
    assert_shows(&suspect.paint(), &["2 of 5", "3 suspect"]);
    assert_eq!(fake.raw_search_calls(), before);
    assert_eq!(fake.tvmaze_calls().len(), 1);
}

#[tokio::test]
async fn kind_restores_cached_rows_after_replacement_cancellation_or_failure() {
    for explicit in [false, true] {
        for cancel in [false, true] {
            let fake = FakeProwlarr::start().await;
            let mut driver = TuiDriver::builder(&fake.url)
                .query("kindfixture S01")
                .build();
            driver.wait_loaded().await;
            if explicit {
                driver.press_char('m');
            }
            let (kind, visible, hidden) = if explicit {
                ("m episodes", "S01E05", "S01–03")
            } else {
                ("m packs", "S01–03", "S01E05")
            };
            assert_shows(&driver.paint(), &[kind, visible, "3 of 4"]);
            let gate = Gate::new();
            if cancel {
                fake.lock().search_gate = Some(gate.clone());
            } else {
                fake.set_fail_searches(1);
            }
            search(&mut driver, "kindfixture S01E05");
            if cancel {
                // The pending frame shows the prospective request's local filters.
                let pending = driver
                    .until("replacement pending", |s| s.contains("Esc cancels"))
                    .await;
                assert_eq!(pending.contains(kind), explicit, "{pending}");
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let started = fake.search_started.notified();
                        if fake.raw_search_calls().len() == 4 {
                            break;
                        }
                        started.await;
                    }
                })
                .await
                .unwrap();
            } else {
                let failed = driver
                    .until("replacement failed", |s| s.contains("HTTP 500"))
                    .await;
                assert_eq!(failed.contains(kind), explicit, "{failed}");
            }
            driver.press(Esc);
            gate.release();
            let restored = driver.wait_loaded().await;
            assert_shows(&restored, &["kindfixture S01", "3 of 4", visible, kind]);
            assert!(!restored.contains(hidden), "{restored}");
            assert_eq!(
                fake.search_queries(),
                ["kindfixture S01", "kindfixture S01E05"]
            );
            assert_eq!(fake.raw_search_calls().len(), 4);
        }
    }
}

#[tokio::test]
async fn kind_and_resolution_prefs_belong_to_the_mode_and_survive_new_queries() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("kindfixture S01")
        .resolutions(&["2160p", "1080p"])
        .build();
    assert_shows(&driver.wait_loaded().await, &["m packs", "v 2160p,1080p"]);
    let before = fake.raw_search_calls();
    driver.press_char('m');
    driver.press_char('v');
    driver.press_char('v');
    assert_shows(&driver.paint(), &["m episodes", "v 1080p", "S01E05"]);
    assert_eq!(fake.raw_search_calls(), before);

    browse(&mut driver, "movies");
    let browse_screen = driver.wait_loaded().await;
    assert_shows(&browse_screen, &["v 2160p,1080p"]);
    assert!(
        !browse_screen.contains("m episodes") && !browse_screen.contains("m packs"),
        "{browse_screen}"
    );
    driver.press_char('m');
    driver.press_char('v');
    assert_shows(&driver.paint(), &["m packs", "v 2160p"]);
    search(&mut driver, "kindfixture S01E05");
    let search_screen = driver.wait_loaded().await;
    assert_shows(&search_screen, &["m episodes", "v 1080p", "3 of 4"]);
    assert!(
        !search_screen.contains("2160p") && !search_screen.contains("S01–03"),
        "{search_screen}"
    );
    browse(&mut driver, "movies");
    assert_shows(&driver.wait_loaded().await, &["m packs", "v 2160p"]);
    assert_eq!(
        fake.search_queries(),
        ["kindfixture S01", "", "kindfixture S01E05", ""]
    );
    assert_eq!(fake.raw_search_calls().len(), 8);
}

#[tokio::test]
async fn config_defaults_and_cli_overrides_reach_the_launch_filters_and_rows() {
    use trova::config::{HostDefaults, load_settings_with_env};

    let fake = FakeProwlarr::start().await;
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("trova");
    fs::create_dir(&config).unwrap();
    let path = config.join("config.toml");
    let env = [
        (
            "XDG_CONFIG_HOME".into(),
            temp.path().to_str().unwrap().into(),
        ),
        ("PROWLARR_API_KEY".into(), fixtures::API_KEY.into()),
        ("PROWLARR_URL".into(), fake.url.clone()),
    ]
    .into();
    for overrides in [false, true] {
        fs::write(&path, format!("history = false\nairdates = false\n[defaults]\nhide_in_library = false\nenglish_only = false\nhide_suspect = {overrides}\nseason_only = false\nmin_seeders = 188\nresolution = [\"1080p\", \"SD\"]\n")).unwrap();
        let settings = load_settings_with_env(false, &HostDefaults::default(), &env).unwrap();
        let mut builder = TuiDriver::builder(settings.base_url.to_string())
            .query("seasonfixture S11")
            .kind(KindFilter::All)
            .default_hide_in_library()
            .defaults(settings.defaults);
        if overrides {
            builder = builder
                .english_only(true)
                .include_suspect(true)
                .min_seeders(0)
                .resolutions(&["1080p"]);
        }
        let mut driver = builder.build();
        let screen = driver.wait_loaded().await;
        assert_shows(
            &screen,
            &["all seasons", "S12E01", "showing suspect", "showing owned"],
        );
        if overrides {
            assert_shows(
                &screen,
                &["4 of 4", "seed ≥ 0", "v 1080p", "S13E01", "Complete"],
            );
            assert!(!screen.contains("showing foreign"), "{screen}");
        } else {
            assert_shows(
                &screen,
                &["2 of 4", "seed ≥ 188", "v 1080p,SD", "showing foreign"],
            );
            assert!(
                !screen.contains("S13E01") && !screen.contains("Complete"),
                "{screen}"
            );
        }
    }
}

#[tokio::test]
async fn library_empty_reason_counts_only_rows_that_survived_season_filter() {
    let fake = FakeProwlarr::start().await;
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir(temp.path().join("Movies")).unwrap();
    let season = temp.path().join("TV Shows/Fixture Show/Season 11");
    fs::create_dir_all(&season).unwrap();
    for episode in [1, 2] {
        fs::write(
            season.join(format!("Fixture Show - S11E{episode:02}.mkv")),
            [],
        )
        .unwrap();
    }
    // Indexer 1 supplies three marked seasons. Replace just indexer 2's
    // unmarked release with a second episode we can match on disk.
    let mut second = fixtures::season_releases().pop().unwrap();
    second["title"] = "Fixture Show S11E02 1080p WEB-DL x264-GRP".into();
    fake.lock()
        .search_payloads
        .insert("2".into(), serde_json::json!([second]));
    let mut driver = TuiDriver::builder(&fake.url)
        .query("seasonfixture S11")
        .kind(KindFilter::All)
        .library_root(temp.path())
        .build();
    let screen = driver
        .until("owned results classified", |s| {
            s.contains("2 of 4") && s.lines().any(|line| line.contains("◆ Fixture Show S11E0"))
        })
        .await;
    assert_shows(&screen, &["2 of 4", "2 other seasons"]);
    let before = fake.raw_search_calls();
    driver.press_char('l');
    let hidden = driver.paint();
    assert_shows(
        &hidden,
        &[
            "2 match; all are already owned and hidden",
            "l   show owned",
        ],
    );
    assert!(!hidden.contains("none are season"), "{hidden}");
    driver.press_char('l');
    assert_shows(&driver.paint(), &["2 of 4", "◆"]);
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn chips_yield_to_a_result_row_and_return_when_the_screen_grows() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("shared")
        .size(80, 24)
        .build();
    let screen = driver.wait_loaded().await;
    assert_shows(&screen, &["showing owned", "S01E01", "S01E02", "S01E03"]);
    let before = fake.raw_search_calls();
    driver.resize(80, 6);
    let narrow = driver.paint();
    assert_shows(&narrow, &["sort quality", "Title", "S01E01", "q quit"]);
    assert!(!narrow.contains("showing owned"), "{narrow}");
    driver.resize(80, 24);
    assert_shows(
        &driver.paint(),
        &["showing owned", "S01E01", "S01E02", "S01E03"],
    );
    assert_eq!(fake.raw_search_calls(), before);
}

#[tokio::test]
async fn zero_resets_live_filters_without_fetching_or_overwriting_other_mode() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .min_seeders(20)
        .max_size_bytes(4 << 30)
        .build();
    driver.wait_loaded().await;
    driver.press_char('s');
    driver.press_char('e');
    driver.press_char('f');
    for _ in 0..6 {
        driver.press(Tab);
    }
    edit(&mut driver, "35");
    driver.press(Tab);
    edit(&mut driver, "3G");
    driver.press(Esc);
    driver.press_ctrl('f');
    driver.paste("FILM");
    driver.press(Esc);
    let searched = driver.paint();
    assert_shows(
        &searched,
        &[
            "seed ≥ 35",
            "size ≤ 3.00 GiB",
            "title “FILM”",
            "showing foreign",
        ],
    );

    browse(&mut driver, "movies");
    let browsed = driver.wait_loaded().await;
    assert_shows(
        &browsed,
        &["seed ≥ 20", "size ≤ 4.00 GiB", "Browse: Movies"],
    );
    assert!(
        !browsed.contains("showing foreign") && !browsed.contains("title “FILM”"),
        "{browsed}"
    );
    let before = fake.raw_search_calls();
    driver.press_char('p');
    driver.press_char('l');
    assert_shows(&driver.paint(), &["p any"]);
    driver.press_char('0');
    let reset = driver.paint();
    assert_shows(
        &reset,
        &[
            "seed ≥ 20",
            "size ≤ 4.00 GiB",
            "Browse: Movies",
            "showing owned",
            "filters reset",
        ],
    );
    assert!(!reset.contains("p any"), "{reset}");
    assert_eq!(fake.raw_search_calls(), before);
    search(&mut driver, "movie");
    let restored = driver.wait_loaded().await;
    assert_shows(
        &restored,
        &[
            "seed ≥ 35",
            "size ≤ 3.00 GiB",
            "title “FILM”",
            "showing foreign",
        ],
    );
    let restored_calls = fake.raw_search_calls();
    driver.press_char('0');
    let reset_search = driver.paint();
    assert_shows(
        &reset_search,
        &["seed ≥ 20", "size ≤ 4.00 GiB", "filters reset"],
    );
    assert!(
        !reset_search.contains("title “FILM”") && !reset_search.contains("showing foreign"),
        "{reset_search}"
    );
    assert_eq!(fake.raw_search_calls(), restored_calls);
}

#[tokio::test]
async fn browse_only_never_creates_history_but_search_quit_flushes_it() {
    let fake = FakeProwlarr::start().await;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("private");
    let path = dir.join("history");
    let mut driver = TuiDriver::builder(&fake.url)
        .browse(true)
        .categories(&[2000])
        .history(path.clone())
        .build();
    let loaded = driver.wait_loaded().await;
    assert!(!loaded.contains("history could not"), "{loaded}");
    driver.press_char('/');
    let footer = driver.footer();
    assert!(
        !footer.contains("Ctrl+R") && !footer.contains("recall"),
        "{footer}"
    );
    assert!(footer.contains("Enter browse"), "{footer}");
    driver.press(Esc);
    driver.press_ctrl('r');
    assert_shows(&driver.paint(), &["query history is empty"]);
    assert!(!dir.exists());
    search(&mut driver, "movie");
    driver.wait_loaded().await;
    search(&mut driver, "last query");
    driver.press_char('q');
    drop(driver);
    assert_eq!(saved_history(&path), ["movie", "last query"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn compact_results_and_filters_advertise_the_current_focus() {
    use trova::tui::LinkSession;

    let fake = FakeProwlarr::start().await;
    for no_color in [false, true] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("rich")
            .links(LinkSession {
                ssh: true,
                tmux: false,
            })
            .no_color(no_color)
            .size(80, 16)
            .build();
        driver.wait_loaded().await;
        let before = fake.raw_search_calls();
        for width in [80, 100, 120, 160] {
            driver.resize(width, 16);
            let results = driver.footer();
            assert_shows(
                &results,
                &[
                    "↑↓ move",
                    "Enter details",
                    "Space pick",
                    "d review",
                    "f filters",
                    "/ search",
                    "? help",
                    "q quit",
                ],
            );
        }
        driver.press_char('f');
        assert!(!driver.paint().contains("pending changes"));
        driver.paste("movies");
        for width in [60, 80, 100, 120, 160] {
            driver.resize(width, 16);
            let panel = driver.paint();
            assert_shows(
                &panel,
                &[
                    "SEARCH · pending changes",
                    "Enter re-runs network search",
                    "movies",
                    "REFINE · live on current results",
                    "[ ] hide owned",
                    "[x] English",
                    "[x] hide suspect",
                ],
            );
            let back = if width < 80 {
                "Ctrl+G back"
            } else {
                "Ctrl+G/Esc close filters"
            };
            assert_shows(
                &driver.footer(),
                &["↓ categories", back, "Tab next", "Ctrl+Q quit"],
            );
        }
        driver.resize(80, 16);
        driver.press(Down);
        let menu = driver.footer();
        assert_shows(
            &menu,
            &["Enter pick", "↑↓ highlight", "Ctrl+G/Esc close dropdown"],
        );
        assert!(!menu.contains("Enter search"));
        driver.press_ctrl('g');
        driver.press_ctrl('u');
        assert!(!driver.paint().contains("pending changes"));
        // Tab back to the results without closing the panel.
        for _ in 0..12 {
            driver.press(Tab);
        }
        assert_shows(
            &driver.footer(),
            &[
                "↑↓ move",
                "Space pick",
                "d review",
                "/ search",
                "Ctrl+G/Esc close filters",
            ],
        );
        driver.press_ctrl('g');
        driver.press_char('?');
        assert_eq!(driver.footer().trim(), "Ctrl+G/Esc back");
        assert_eq!(fake.raw_search_calls(), before);
    }
}

#[tokio::test]
async fn category_picker_and_checkboxes_work_end_to_end() {
    let fake = FakeProwlarr::start().await;
    let temp = tempfile::tempdir().unwrap();
    fixtures::make_library(temp.path());
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .library_root(temp.path())
        .size(120, 32)
        .build();
    driver.wait_loaded().await;

    // Browse via the compact category picker dropdown.
    driver.press_char('b');
    assert_shows(
        &driver.paint(),
        &[
            "SEARCH · Enter re-runs network search",
            "REFINE · live on current results",
            "size ≤ │none",
            "Enter browse",
        ],
    );
    driver.press(Down);
    let picker = driver.paint();
    assert_shows(&picker, &["Movies (2000)", "TV (5000)"]);
    assert!(!picker.contains("All categories"), "{picker}");
    driver.press(Enter);
    assert_shows(&driver.paint(), &["categories │movies"]);
    driver.press(Enter);
    let browsed = driver.wait_loaded().await;
    assert_shows(&browsed, &["Browse: Movies"]);

    // Toggle hide-owned checkbox directly with Space (no dropdown).
    driver.press_char('f');
    for _ in 0..9 {
        driver.press(Tab);
    }
    assert_shows(&driver.paint(), &["[ ] hide owned"]);
    driver.press_char(' ');
    let toggled = driver.paint();
    assert_shows(&toggled, &["[x] hide owned", "1 owned"]);
    assert!(!toggled.contains("Flagged.Film"), "{toggled}");

    // At 80x8 (5 filter rows), Ctrl+F and Tab keep row-5 controls visible.
    driver.press(Esc);
    driver.resize(80, 8);
    driver.press_ctrl('f');
    driver.type_text("SECOND");
    assert_shows(&driver.paint(), &["title │SECOND", "[x] hide owned"]);
    driver.press(Tab);
    driver.press_char(' ');
    assert_shows(&driver.paint(), &["[ ] hide owned"]);
}

#[tokio::test]
async fn empty_results_omit_owned_hint_without_library_and_use_singular_release_count() {
    let fake = FakeProwlarr::start().await;
    fake.lock().search_payloads.insert(
        "1".into(),
        serde_json::json!([{
            "title": "Solo.Film.2024.1080p.WEB-DL.x264-GRP",
            "seeders": 50,
            "size": 1_000_000_000_u64,
            "indexer": "Alpha",
            "indexerId": 1,
            "infoHash": "1111",
            "guid": "magnet:?xt=urn:btih:1111",
        }]),
    );
    fake.lock()
        .search_payloads
        .insert("2".into(), serde_json::json!([]));
    let mut driver = TuiDriver::builder(&fake.url)
        .query("solo")
        .size(120, 30)
        .build();
    driver.wait_loaded().await;

    // Cycle resolution to 2160p so the single 1080p release is hidden.
    driver.press_char('v');
    let empty = driver.paint();
    assert_shows(&empty, &["1 release at other resolutions hidden"]);
    assert!(!empty.contains("1 releases"), "{empty}");
    assert!(!empty.contains("l   show owned"), "{empty}");
}
