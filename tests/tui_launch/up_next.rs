//! Exercise the handoff between the independent Up Next queue and the main
//! screen. Opening cached results must not issue a second search or a grab.
use super::*;
use axum::{extract::Query, http::HeaderMap, routing::post};
use std::{collections::HashMap, fs, sync::Mutex};

async fn expect_text(app: &mut App, screen: &mut Terminal<TestBackend>, needle: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !paint(app, screen).contains(needle) {
            app.update().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected visible {needle}"));
}

fn ctrl(ch: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
}

fn open_protocol_with_drafts(app: &mut App, screen: &mut Terminal<TestBackend>) {
    app.event(key(KeyCode::Char('/'))).unwrap();
    app.event(Event::Paste("draft query".into())).unwrap();
    app.event(key(KeyCode::Esc)).unwrap();
    app.event(key(KeyCode::Char('f'))).unwrap();
    app.event(Event::Paste("movies,5000".into())).unwrap();
    for code in [KeyCode::Tab, KeyCode::Tab, KeyCode::Enter, KeyCode::Down] {
        app.event(key(code)).unwrap();
    }
    assert!(paint(app, screen).contains("usenet"));
}

fn assert_protocol_resumed(app: &mut App, screen: &mut Terminal<TestBackend>) {
    let main = paint(app, screen);
    assert!(main.contains("usenet"), "overlay remains open");
    assert!(main.lines().nth(1).unwrap().contains("draft query"));
    assert!(main.contains("movies,5000"), "filter bar and draft remain");
    // Enter applies the highlight from before the modal. Enter again reopens
    // this same Select, where Up and Enter restore the original protocol.
    app.event(key(KeyCode::Enter)).unwrap();
    let selected = paint(app, screen);
    assert!(selected.contains("protocol │usenet"));
    assert!(!selected.contains("protocol │any"));
    for code in [KeyCode::Enter, KeyCode::Up, KeyCode::Enter] {
        app.event(key(code)).unwrap();
    }
    assert!(paint(app, screen).contains("protocol │torrent"));
}

#[tokio::test]
async fn up_next_opens_only_exact_episode_results_from_cache() {
    let dates = Arc::new(AtomicUsize::new(0));
    let lookups = dates.clone();
    let catalog = move |headers: HeaderMap, Query(args): Query<HashMap<String, String>>| {
        assert_eq!(args["q"], "Alpha");
        assert!(!headers.contains_key("x-api-key"));
        lookups.fetch_add(1, Ordering::SeqCst);
        async { Json(json!([{"show":{"id":7,"name":"Alpha"}}])) }
    };
    let details = dates.clone();
    let schedule = move |headers: HeaderMap, Query(args): Query<HashMap<String, String>>| {
        assert_eq!(args["embed"], "episodes");
        assert!(!headers.contains_key("x-api-key"));
        details.fetch_add(1, Ordering::SeqCst);
        async {
            Json(
                json!({"name":"Alpha","status":"Running","_embedded":{"episodes":[
                    {"season":1,"number":1,"airdate":"2020-01-01"},
                    {"season":1,"number":2,"airdate":"2020-01-02"}
                ]}}),
            )
        }
    };
    let tv = server::Server::start(
        Router::new()
            .route("/search/shows", get(catalog))
            .route("/shows/7", get(schedule)),
    )
    .await;
    let queries = Arc::new(Mutex::new(Vec::new()));
    let records = queries.clone();
    let search = move |Query(args): Query<HashMap<String, String>>| {
        records
            .lock()
            .unwrap()
            .push((args["query"].clone(), args["categories"].clone()));
        async {
            Json(json!([
                {"title":"Alpha S01E02 1080p WEB-DL ENG","protocol":"torrent","seeders":30,"guid":"good","indexerId":1},
                {"title":"Alpha S01E04 2160p WEB-DL ENG","protocol":"torrent","seeders":100,"guid":"other","indexerId":1}
            ]))
        }
    };
    let grabs = Arc::new(AtomicUsize::new(0));
    let sent = grabs.clone();
    let prowlarr = server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id":1,"name":"Fixture","enable":true}])) }),
            )
            .route(
                "/api/v1/search",
                get(search).merge(post(move || {
                    sent.fetch_add(1, Ordering::SeqCst);
                    async { StatusCode::OK }
                })),
            ),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let shows = root.path().join("TV Shows");
    let alpha = shows.join("Alpha");
    fs::create_dir_all(&alpha).unwrap();
    fs::write(alpha.join("Alpha S01E01.mkv"), []).unwrap();
    let mut cfg = settings(&prowlarr.url, root.path());
    cfg.tv_dir = Some(shows);
    cfg.tvmaze_url = Some(tv.url.parse().unwrap());
    let mut app = app(cfg, "");
    let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.mount(Rect::new(0, 0, 120, 32)).unwrap();
    expect_text(&mut app, &mut screen, "library index ready").await;
    app.event(key(KeyCode::Esc)).unwrap(); // move from the splash query to the pane
    open_protocol_with_drafts(&mut app, &mut screen);
    app.event(ctrl('n')).unwrap();
    let initial = paint(&mut app, &mut screen);
    assert!(initial.contains("Unchecked (1)") && !initial.contains("search all ready"));
    app.event(ctrl('g')).unwrap();
    assert_protocol_resumed(&mut app, &mut screen);
    assert_eq!(dates.load(Ordering::SeqCst), 0);
    assert!(queries.lock().unwrap().is_empty());
    app.event(ctrl('n')).unwrap();
    app.event(key(KeyCode::Char('r'))).unwrap();
    expect_text(&mut app, &mut screen, "Schedule check complete").await;
    assert!(paint(&mut app, &mut screen).contains("READY Alpha · S01E02"));
    assert!(queries.lock().unwrap().is_empty());
    // First Enter searches Alpha S01E02 and auto-opens the results table.
    app.event(key(KeyCode::Enter)).unwrap();
    expect_text(&mut app, &mut screen, "1 of 2").await;
    for attempt in 0..2 {
        if attempt > 0 {
            app.event(key(KeyCode::Enter)).unwrap();
        }
        let main = paint(&mut app, &mut screen);
        assert!(
            main.lines().nth(1).unwrap().contains("Alpha S01E02"),
            "query field should show the applied cached episode"
        );
        assert!(main.contains("1 of 2"));
        assert!(main.contains("1 not exact episode"));
        assert!(
            !main.contains("S01E04"),
            "different episode must not enter the cache"
        );
        app.event(key(KeyCode::Char('d'))).unwrap();
        assert!(paint(&mut app, &mut screen).contains("n cancel"));
        app.event(key(KeyCode::Char('n'))).unwrap();
        app.event(ctrl('n')).unwrap();
        assert!(paint(&mut app, &mut screen).contains("1 exact listings"));
    }
    assert_eq!(
        *queries.lock().unwrap(),
        [("Alpha S01E02".into(), "5000".into())]
    );
    assert_eq!(dates.load(Ordering::SeqCst), 2);
    assert_eq!(grabs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn quit_guard_and_denied_up_next_preserve_the_main_dropdown() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let grabs = Arc::new(AtomicUsize::new(0));
    let grab = {
        let (entered, release, grabs) = (entered.clone(), release.clone(), grabs.clone());
        move || {
            let (entered, release, grabs) = (entered.clone(), release.clone(), grabs.clone());
            async move {
                grabs.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                StatusCode::OK
            }
        }
    };
    let searches = Arc::new(AtomicUsize::new(0));
    let search = {
        let searches = searches.clone();
        move || {
            searches.fetch_add(1, Ordering::SeqCst);
            async {
                Json(
                    json!([{"title":"Guard Fixture 2025","protocol":"torrent","seeders":30,
                    "guid":"guard-fixture","indexerId":1}]),
                )
            }
        }
    };
    let fixture = server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id":1,"name":"Fixture","enable":true}])) }),
            )
            .route("/api/v1/search", get(search).post(grab)),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut app = app(settings(&fixture.url, root.path()), "original");
    let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.mount(Rect::new(0, 0, 120, 32)).unwrap();
    expect_text(&mut app, &mut screen, "1 of 1").await;
    app.event(key(KeyCode::Char('d'))).unwrap();
    assert!(paint(&mut app, &mut screen).contains("n cancel"));
    assert_eq!(grabs.load(Ordering::SeqCst), 0);
    app.event(key(KeyCode::Char('y'))).unwrap(); // one intentional loopback POST
    tokio::time::timeout(Duration::from_secs(30), entered.notified())
        .await
        .unwrap();
    app.event(key(KeyCode::Esc)).unwrap(); // hide progress, leave grab in flight

    open_protocol_with_drafts(&mut app, &mut screen);
    app.event(ctrl('n')).unwrap();
    let denied = paint(&mut app, &mut screen);
    assert!(denied.contains("TVmaze is disabled"));
    assert!(denied.contains("usenet"), "no modal took focus");
    app.event(ctrl('q')).unwrap();
    assert!(paint(&mut app, &mut screen).contains("keep working"));
    app.event(key(KeyCode::Esc)).unwrap();
    assert!(!app.exiting());
    assert_protocol_resumed(&mut app, &mut screen);

    release.notify_one();
    expect_text(&mut app, &mut screen, "✓ 1 grabbed").await;
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    assert_eq!(grabs.load(Ordering::SeqCst), 1);
}
