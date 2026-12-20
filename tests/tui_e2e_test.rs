//! End-to-end checks through the real app, keyboard, TestBackend, and loopback wire.
#[path = "tui_e2e/grabs.rs"]
mod grabs;
#[path = "tui_e2e/identity.rs"]
mod identity;
#[path = "tui_e2e/library.rs"]
mod library;
#[path = "tui_e2e/search.rs"]
mod search;
#[cfg(feature = "readline")]
#[path = "tui_e2e/search_equivalence.rs"]
mod search_equivalence;
#[path = "tui_e2e/television.rs"]
mod television;
mod tui_harness;

use crossterm::event::KeyCode::{Enter, Esc};
use serde_json::{Value, json};
use std::time::Duration;
use tui_harness::{
    TuiDriver,
    fixtures::releases_default,
    server::{FakeProwlarr, Gate, QueryParams},
};

const FIRST: &str = "magnet:?xt=urn:btih:AAAA";
const SECOND: &str = "magnet:?xt=urn:btih:BBBB";

async fn visible(driver: &mut TuiDriver, text: &str) -> String {
    driver.until(text, |screen| screen.contains(text)).await
}

async fn landed(driver: &mut TuiDriver, text: &str) -> String {
    driver
        .until(text, |screen| {
            screen.contains(text) && !screen.contains("Esc cancels")
        })
        .await
}

async fn recorded(label: &str, mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no loopback request for {label}"));
}

fn submit(driver: &mut TuiDriver, query: &str) {
    driver.press_char('/');
    driver.press_ctrl('u');
    driver.paste(query);
    driver.press(Enter);
}

fn query(screen: &str) -> &str {
    screen.lines().nth(1).unwrap()
}

fn row<'a>(screen: &'a str, text: &str) -> &'a str {
    screen
        .lines()
        .find(|line| line.contains(text))
        .unwrap_or_else(|| panic!("missing row {text}:\n{screen}"))
}

fn post(id: u64, guid: &str) -> Value {
    json!({"indexerId": id, "guid": guid})
}

#[tokio::test]
async fn splash_probe_failure_can_retry_then_enter_searches() {
    let fake = FakeProwlarr::start().await;
    fake.lock().fail_probes_remaining = 1;
    let mut driver = TuiDriver::builder(&fake.url).size(120, 40).build();
    let failed = visible(&mut driver, "HTTP 401").await;
    assert!(!failed.contains("bad key"));
    assert!(driver.footer().contains("r retry"));
    driver.press_char('r');
    driver
        .until("probe recovered", |screen| {
            screen.contains("2 indexers") && !screen.contains("HTTP 401")
        })
        .await;
    assert!(fake.raw_search_calls().is_empty());
    assert!(fake.posts().is_empty());
    submit(&mut driver, "movie");
    landed(&mut driver, "3 of 5").await;
    assert_eq!(fake.search_queries(), ["movie"]);
    driver.press_char('q');
    assert!(driver.app.exiting());
    assert_eq!(driver.app.exit_code(), 0);
}

#[tokio::test]
async fn held_search_animates_eight_inert_skeleton_rows_then_stops() {
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    fake.lock().search_gate = Some(hold.clone());
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(120, 40)
        .build();
    let initial = visible(&mut driver, "0/2 indexers answered").await;
    let skeletons = |screen: &str| {
        screen
            .lines()
            .filter(|line| line.contains("--------"))
            .count()
    };
    assert_eq!(skeletons(&initial), 8, "{initial}");
    // Compare spinner glyph, not just elapsed text.
    let glyph = row(&initial, "0/2 indexers answered")
        .trim_start()
        .chars()
        .next()
        .unwrap();
    driver.tick_after(Duration::from_secs(1));
    let next = driver.paint();
    assert_ne!(
        row(&next, "0/2 indexers answered")
            .trim_start()
            .chars()
            .next()
            .unwrap(),
        glyph
    );
    assert!(next.contains("180s timeout · Ctrl+G/Esc cancels"));
    driver.type_text(" ad");
    assert!(fake.posts().is_empty());
    assert!(!driver.paint().contains("Grab 1 release?"));
    hold.release();
    let done = landed(&mut driver, "3 of 5").await;
    assert_eq!(skeletons(&done), 0);
    driver.tick_after(Duration::from_secs(2));
    assert_eq!(driver.paint(), done);
}

#[tokio::test]
async fn escape_during_indexer_resolution_sends_no_search_gets() {
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    fake.lock().probe_gate = Some(hold.clone());
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .indexer("pirate")
        .build();
    let resolving = visible(&mut driver, "resolving indexer").await;
    recorded("indexer resolution", || {
        fake.lock()
            .requests
            .iter()
            .any(|r| r.path == "/api/v1/indexer")
    })
    .await;
    assert!(!resolving.contains("--------"));
    let glyph = row(&resolving, "resolving indexer")
        .trim_start()
        .chars()
        .next();
    driver.tick_after(Duration::from_secs(1));
    assert_ne!(
        row(&driver.paint(), "resolving indexer")
            .trim_start()
            .chars()
            .next(),
        glyph
    );
    driver.press(Esc);
    hold.release();
    let cancelled = driver.settle(Duration::from_millis(250)).await;
    assert!(query(&cancelled).contains("movie"));
    assert!(!cancelled.contains("Esc cancels"));
    assert!(fake.raw_search_calls().is_empty());
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn replacement_clears_marks_and_cancel_restores_cached_request() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .categories(&[2000])
        .build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char(' ');
    assert!(row(&driver.paint(), "Flagged.Film").contains('▪'));
    let hold = Gate::new();
    fake.lock().search_gate = Some(hold.clone());
    submit(&mut driver, "nothing");
    recorded("replacement fan-out", || fake.raw_search_calls().len() == 4).await;
    let pending = driver.paint();
    assert!(
        pending.contains("Esc cancels")
            && !pending.contains("Flagged.Film")
            && !pending.contains('▪'),
        "{pending}"
    );
    driver.type_text(" ad");
    assert!(fake.posts().is_empty());
    driver.press_char('/');
    let editing = driver.paint();
    assert!(
        editing.contains("searching") && !editing.contains("Esc cancels"),
        "{editing}"
    );
    driver.press(Esc);
    assert!(driver.paint().contains("Esc cancels"));
    driver.press(Esc);
    let restored = driver.paint();
    assert!(query(&restored).contains("movie"));
    assert!(restored.contains("Search: Movies"));
    assert!(restored.contains("3 of 5"));
    assert!(row(&restored, "Flagged.Film").contains('▪'), "{restored}");
    hold.release();
    let after = driver.settle(Duration::from_millis(250)).await;
    assert!(row(&after, "Flagged.Film").contains('▪'));
    assert_eq!(fake.search_queries(), ["movie", "nothing"]);
}

#[tokio::test]
async fn failed_replacement_retries_the_failed_query_not_the_cached_one() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    landed(&mut driver, "3 of 5").await;
    fake.set_fail_searches(1);
    submit(&mut driver, "nothing");
    let failed = landed(&mut driver, "HTTP 500").await;
    assert!(
        !failed.contains("Flagged.Film") && !failed.contains("indexer error"),
        "{failed}"
    );
    assert!(query(&failed).contains("nothing"));
    assert!(driver.footer().contains("r retry"));
    driver.press_char('/');
    assert!(!driver.paint().contains("r retry"));
    driver.press(Esc);
    driver.type_text(" dr");
    landed(&mut driver, "0 of 0").await;
    assert_eq!(fake.search_queries(), ["movie", "nothing", "nothing"]);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn exact_search_and_browse_wire_parameters() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("film & more")
        .indexer("YTS")
        .categories(&[2000, 5000])
        .limit(7)
        .build();
    landed(&mut driver, "of 2").await;
    let search = QueryParams::from([
        ("query".into(), vec!["film & more".into()]),
        ("indexerIds".into(), vec!["2".into()]),
        ("categories".into(), vec!["2000".into(), "5000".into()]),
        ("type".into(), vec!["search".into()]),
        ("limit".into(), vec!["7".into()]),
    ]);
    assert_eq!(fake.raw_search_calls(), std::slice::from_ref(&search));
    driver.press_char('b');
    assert!(query(&driver.paint()).contains("film & more"));
    driver.press_ctrl('u');
    driver.paste("movies,tv");
    driver.press(Enter);
    recorded("browse request", || fake.raw_search_calls().len() == 2).await;
    let mut browse = search.clone();
    browse.insert("query".into(), vec![String::new()]);
    assert_eq!(fake.raw_search_calls(), [search, browse]);
    let state = fake.lock();
    let requests: Vec<_> = state
        .requests
        .iter()
        .filter(|r| r.path == "/api/v1/search")
        .collect();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|r| r.method == "GET" && r.body.is_none())
    );
}

#[tokio::test]
async fn progressive_rows_remain_pickable_and_keep_cursor_and_columns_during_rerank() {
    let fake = FakeProwlarr::start().await;
    let (middle, last) = (Gate::new(), Gate::new());
    {
        let mut state = fake.lock();
        state.indexer_payload = Some(json!([
            {"id":1,"name":"First","enable":true}, {"id":2,"name":"Faster","enable":true},
            {"id":3,"name":"Last","enable":true}
        ]));
        state.indexer_gates.insert("2".into(), middle.clone());
        state.indexer_gates.insert("3".into(), last.clone());
        state.search_payloads.insert("1".into(), json!([{"indexerId":1,"indexer":"First","title":"First Movie 2020","protocol":"torrent","seeders":50,"guid":"first"}]));
        state.search_payloads.insert("2".into(), json!([{"indexerId":2,"indexer":"A Much Longer Indexer Name","title":"Second Movie 2022 2160p WEB-DL DDP5.1 Atmos DV HDR H.265","protocol":"torrent","seeders":100,"leechers":12,"guid":"second"}]));
        state.search_payloads.insert("3".into(), json!([]));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(180, 40)
        .build();
    let early = visible(&mut driver, "First Movie").await;
    assert!(early.contains("1/3 indexers answered"));
    let header = row(&early, "Indexer").to_owned();
    driver.press_char(' ');
    assert!(row(&driver.paint(), "First Movie").contains('▪'));
    middle.release();
    let live = visible(&mut driver, "Second Movie").await;
    assert!(live.contains("2/3 indexers answered"));
    assert_eq!(row(&live, "Indexer"), header);
    assert!(live.find("Second Movie").unwrap() < live.find("First Movie").unwrap());
    assert!(row(&live, "First Movie").contains('▪'));
    let y = live
        .lines()
        .position(|line| line.contains("First Movie"))
        .unwrap() as u16;
    assert_eq!(driver.cell(0, y).bg, ratatui::style::Color::DarkGray);
    last.release();
    let final_screen = landed(&mut driver, "2 of 2").await;
    let final_header = row(&final_screen, "Indexer");
    assert!(final_header.find("Quality").unwrap() < header.find("Quality").unwrap());
    assert!(final_header.find("Indexer").unwrap() < header.find("Indexer").unwrap());
    driver.confirm_grab();
    visible(&mut driver, "1 grabbed").await;
    assert_eq!(fake.posts(), [post(1, "first")]);
}

#[tokio::test]
async fn partial_failure_is_safe_and_gzip_overflow_only_discards_its_indexer() {
    for gzip in [false, true] {
        let fake = FakeProwlarr::start().await;
        {
            let mut state = fake.lock();
            state.indexer_payload = Some(json!([
                {"id":1,"name":"Bad\u{1b}]52;c;fixture-control\u{7}Tracker","enable":true},
                {"id":2,"name":"YTS","enable":true}
            ]));
            if gzip {
                state.search_payloads.insert(
                    "1".into(),
                    json!([{"ignored": "a".repeat(trova::client::MAX_JSON_RESPONSE_BYTES)}]),
                );
                state.gzip_searches.extend(["1".into(), "2".into()]);
                state
                    .search_payloads
                    .insert("2".into(), json!([releases_default()[1]]));
            } else {
                state.failing_indexers.insert("1".into());
            }
        }
        let mut driver = TuiDriver::builder(&fake.url)
            .query("movie")
            .size(150, 40)
            .build();
        let screen = landed(&mut driver, "Tracker failed:").await;
        assert!(screen.contains("indexer Bad"));
        assert!(screen.contains("SECOND"));
        assert!(!screen.contains("Flagged.Film"));
        for secret in ["indexer error", "\u{1b}", "\u{7}"] {
            assert!(!screen.contains(secret));
        }
        assert!(
            screen.contains(if gzip { "response exceeds" } else { "HTTP 500" }),
            "{screen}"
        );
        assert_eq!(fake.raw_search_calls().len(), 2);
    }
}

#[tokio::test]
async fn malformed_wire_rows_warn_without_losing_a_valid_grab_target() {
    let fake = FakeProwlarr::start().await;
    let guid = "https://tracker.invalid/dl?passkey=synthetic-target";
    {
        let mut state = fake.lock();
        state.indexer_payload = Some(json!([
            {"id":1,"name":"Fixture","enable":true}, {"name":"fixture-private-indexer"}
        ]));
        state.search_payloads.insert("1".into(), json!([
            null, {"indexerId":1,"guid":"fixture-untitled-target"},
            {"title":format!("Fictional {}full-title-marker", "long ".repeat(100)), "protocol":"torrent", "guid":guid,"indexerId":1,"seeders":"fixture-invalid-seeders"}
        ]));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .limit(7)
        .show(1)
        .sort(trova::models::SortOrder::Prowlarr)
        .size(150, 40)
        .build();
    let screen = landed(&mut driver, "skipped 2 invalid release rows").await;
    assert!(screen.contains("Fictional") && screen.contains("skipped 1 invalid indexer row"));
    for private in [
        "fixture-private-indexer",
        "fixture-untitled-target",
        "fixture-invalid-seeders",
        guid,
    ] {
        assert!(!screen.contains(private));
    }
    assert_eq!(fake.raw_search_calls()[0]["limit"], ["7"]);
    driver.confirm_grab();
    visible(&mut driver, "1 grabbed").await;
    assert_eq!(fake.posts(), [post(1, guid)]);
}

#[tokio::test]
async fn modal_defaults_to_cancel_and_only_explicit_confirmation_posts() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char(' ');
    assert!(row(&driver.paint(), "Flagged.Film").contains('▪'));
    for cancel in [Enter, crossterm::event::KeyCode::Char('n'), Esc] {
        driver.type_text("ddd");
        let confirm = driver.paint();
        assert!(
            confirm.contains("Grab 1 release?") && confirm.contains("Flagged.Film"),
            "{confirm}"
        );
        driver.press(cancel);
        if cancel == Enter {
            driver.press(Enter);
        }
        assert!(!driver.paint().contains("Grab 1 release?"));
        assert!(fake.posts().is_empty());
    }
    driver.press(Esc);
    driver.confirm_grab();
    visible(&mut driver, "1 grabbed").await;
    assert_eq!(fake.posts(), [post(1, FIRST)]);
    assert_eq!(driver.app.exit_code(), 0);
    assert!(driver.report_text().contains("1 grabbed, 0 failed"));
    let state = fake.lock();
    let request = state
        .requests
        .iter()
        .find(|request| request.method == "POST")
        .unwrap();
    assert_eq!(request.path, "/api/v1/search");
    assert!(request.query.is_empty());
    assert_eq!(request.headers["x-api-key"], tui_harness::fixtures::API_KEY);
}

#[tokio::test]
async fn an_unpicked_focused_row_grabs_only_that_row() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    landed(&mut driver, "3 of 5").await;
    driver.type_text("jd");
    let dialog = driver.paint();
    assert!(dialog.contains("Movie.2012.720p.SECOND"));
    driver.press_char('y');
    visible(&mut driver, "1 grabbed").await;
    assert_eq!(fake.posts(), [post(2, SECOND)]);
}
