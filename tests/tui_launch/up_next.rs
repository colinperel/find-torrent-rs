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
    let open = || Event::Key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    app.event(open()).unwrap();
    assert!(paint(&mut app, &mut screen).contains("Search all ready"));
    assert_eq!(dates.load(Ordering::SeqCst), 0);
    app.event(key(KeyCode::Char('r'))).unwrap();
    expect_text(&mut app, &mut screen, "Schedule check complete").await;
    assert!(paint(&mut app, &mut screen).contains("ready S01E02"));
    assert!(queries.lock().unwrap().is_empty());
    app.event(key(KeyCode::Enter)).unwrap();
    expect_text(&mut app, &mut screen, "Search complete").await;
    for _ in 0..2 {
        app.event(key(KeyCode::Enter)).unwrap();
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
        app.event(open()).unwrap();
        assert!(paint(&mut app, &mut screen).contains("1 exact listings"));
    }
    assert_eq!(
        *queries.lock().unwrap(),
        [("Alpha S01E02".into(), "5000".into())]
    );
    assert_eq!(dates.load(Ordering::SeqCst), 2);
    assert_eq!(grabs.load(Ordering::SeqCst), 0);
}
