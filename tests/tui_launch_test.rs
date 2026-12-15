//! Foreground integration: a stale startup probe must not reclaim focus or
//! replace the successful search's header. All IO is private or loopback.
#[path = "tui_launch/focus.rs"]
mod focus;
#[path = "tui_launch/resize.rs"]
mod resize;
#[path = "tui_launch/results_pointer.rs"]
mod results_pointer;
#[path = "support/server.rs"]
mod server;
#[path = "tui_launch/splash.rs"]
mod splash;
#[path = "tui_launch/up_next.rs"]
mod up_next;

use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use find_torrent::{
    models::Settings,
    results::LaunchFilters,
    tui::{
        app::{App, Launch},
        links::LinkSession,
    },
};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

fn settings(url: &str, root: &std::path::Path) -> Settings {
    Settings {
        base_url: url.parse().unwrap(),
        api_key: "fixture".into(),
        movies_dir: None,
        movies_dir_explicit: false,
        tv_dir: None,
        tv_dir_explicit: false,
        media_dir: Some(root.into()),
        history: false,
        history_path: None,
        tvmaze_url: None,
        tvmaze_cache_path: None,
        defaults: Default::default(),
    }
}
fn app(settings: Settings, query: &str) -> App {
    let launch = Launch {
        query: query.into(),
        browse: false,
        indexer: None,
        limit: 50.into(),
        show: None,
        kind_explicit: false,
        no_color: true,
        filters: LaunchFilters::resolve(&Default::default(), &settings.defaults, false, true, None),
    };
    App::new(
        launch,
        settings,
        LinkSession::default(),
        tokio::runtime::Handle::current(),
    )
    .unwrap()
}

fn paint(app: &mut App, screen: &mut Terminal<TestBackend>) -> String {
    app.paint(screen).unwrap();
    let buf = screen.backend().buffer();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[tokio::test]
async fn search_replaces_a_stalled_splash_probe_without_losing_results_focus() {
    tokio::time::timeout(Duration::from_secs(30), search_past_probe())
        .await
        .expect("held startup probe must not block search, focus or exit");
}

async fn search_past_probe() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let listings = Arc::new(AtomicUsize::new(0));
    let probe = {
        let (started, release, listings) = (started.clone(), release.clone(), listings.clone());
        move || {
            let (started, release, listings) = (started.clone(), release.clone(), listings.clone());
            async move {
                if listings.fetch_add(1, Ordering::SeqCst) == 0 {
                    started.notify_one();
                    release.notified().await;
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                Json(json!([{"id":1,"name":"Fixture","enable":true}])).into_response()
            }
        }
    };
    let searches = Arc::new(AtomicUsize::new(0));
    let count = searches.clone();
    let search = move || {
        count.fetch_add(1, Ordering::SeqCst);
        async {
            Json(
                json!([{"title":"Fixture 2025 1080p WEB-DL","protocol":"torrent","seeders":32,"guid":"magnet:?xt=urn:btih:demo","indexer":"Fixture","indexerId":1}]),
            )
        }
    };
    let fixture = server::Server::start(
        Router::new()
            .route("/api/v1/indexer", get(probe))
            .route("/api/v1/search", get(search)),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut app = app(settings(&fixture.url, root.path()), "");
    let mut screen = Terminal::new(TestBackend::new(100, 28)).unwrap();
    app.mount(Rect::new(0, 0, 100, 28)).unwrap();
    started.notified().await;
    assert!(paint(&mut app, &mut screen).contains("prowlarr — checking"));
    app.event(Event::Paste("fixture".into())).unwrap();
    app.event(key(KeyCode::Enter)).unwrap();
    loop {
        let painted = paint(&mut app, &mut screen);
        if painted.lines().next().unwrap().contains("1 indexer") && painted.contains("1 of 1") {
            break;
        }
        app.update().await;
    }
    release.notify_one();
    assert_eq!(listings.load(Ordering::SeqCst), 3); // startup, search targets, replacement probe
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    app.event(key(KeyCode::Char(' '))).unwrap();
    let painted = paint(&mut app, &mut screen);
    assert!(
        painted.contains("1 picked"),
        "a completed search must leave focus on actual rows"
    );
    assert!(!painted.contains("unreachable"));
    // Copy from details into the emulated terminal; like the oracle's text
    // input the query can paste that same local clipboard without reading it
    // back from the OS. Pasting must not submit the query.
    app.event(key(KeyCode::Enter)).unwrap();
    let mut osc = Vec::new();
    app.event_with(key(KeyCode::Char('c')), &mut osc, |_| {
        panic!("copy must not launch a browser")
    })
    .unwrap();
    assert!(osc.starts_with(b"\x1b]52;c;") && osc.ends_with(b"\x07"));
    let link = "magnet:?xt=urn:btih:demo";
    assert!(!paint(&mut app, &mut screen).contains(link));
    app.event(key(KeyCode::Char('/'))).unwrap();
    app.event(Event::Key(KeyEvent::new(
        KeyCode::Char('v'),
        KeyModifiers::CONTROL,
    )))
    .unwrap();
    assert!(
        paint(&mut app, &mut screen)
            .lines()
            .nth(1)
            .unwrap()
            .contains(link),
        "explicit editor paste must use the link that was copied"
    );
    assert_eq!(searches.load(Ordering::SeqCst), 1);
    app.event(key(KeyCode::Esc)).unwrap();
    app.event(key(KeyCode::Char('q'))).unwrap();
    assert!(app.exiting());
    assert_eq!(app.exit_code(), 0);
}

// The first Escape belongs to the input editor, the second to the running
// replacement. Restore must change the visible query and rows without a GET.
#[tokio::test]
async fn escape_in_a_replacement_restores_the_applied_rows_without_a_refetch() {
    tokio::time::timeout(Duration::from_secs(30), restore_without_refetch())
        .await
        .unwrap();
}
async fn restore_without_refetch() {
    use axum::extract::Query;
    use std::collections::HashMap;
    let gate = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let searches = Arc::new(AtomicUsize::new(0));
    let search = {
        let (gate, entered, searches) = (gate.clone(), entered.clone(), searches.clone());
        move |Query(args): Query<HashMap<String, String>>| {
            let (gate, entered, searches) = (gate.clone(), entered.clone(), searches.clone());
            async move {
                searches.fetch_add(1, Ordering::SeqCst);
                let title = match args.get("query").map(String::as_str) {
                    Some("movie") => "Applied Fixture 2025",
                    Some("other") => {
                        entered.notify_one();
                        gate.notified().await;
                        "Abandoned Fixture 2024"
                    }
                    _ => panic!("unexpected search query"),
                };
                Json(
                    json!([{"title":title,"guid":"fixture","indexerId":1,"protocol":"torrent","seeders":30}]),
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
            .route("/api/v1/search", get(search)),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut app = app(settings(&fixture.url, root.path()), "movie");
    let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.mount(Rect::new(0, 0, 120, 32)).unwrap();
    loop {
        let visible = paint(&mut app, &mut screen);
        if visible.contains("Applied Fixture")
            && visible.contains("1 of 1")
            && !visible.contains("Esc cancels")
        {
            break;
        }
        app.update().await;
    }
    app.event(key(KeyCode::Char('/'))).unwrap();
    app.event(Event::Paste("other".into())).unwrap();
    app.event(key(KeyCode::Enter)).unwrap();
    entered.notified().await;
    while !paint(&mut app, &mut screen).contains("0/1 indexers answered") {
        app.update().await;
    }
    app.event(key(KeyCode::Char('/'))).unwrap();
    app.event(key(KeyCode::Esc)).unwrap();
    let pending = paint(&mut app, &mut screen);
    assert!(pending.contains("Ctrl+G/Esc cancel search"));
    assert!(!pending.contains("Applied Fixture"));
    app.event(key(KeyCode::Esc)).unwrap();
    let restored = paint(&mut app, &mut screen);
    assert!(restored.contains("previous results restored"));
    assert!(restored.lines().nth(1).unwrap().contains("movie"));
    assert!(restored.contains("Applied Fixture"));
    app.event(key(KeyCode::Char(' '))).unwrap();
    assert!(paint(&mut app, &mut screen).contains("1 picked"));
    assert_eq!(searches.load(Ordering::SeqCst), 2);
    gate.notify_one();
}

// Ctrl+G is Back wherever Esc is: in details, a dialog, help and a field.
#[tokio::test]
async fn ctrl_g_backs_out_of_every_layer() {
    tokio::time::timeout(Duration::from_secs(30), ctrl_g_back())
        .await
        .unwrap();
}
async fn ctrl_g_back() {
    use crossterm::event::{KeyEventKind, KeyEventState};
    let fixture = server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id":1,"name":"Fixture","enable":true}])) }),
            )
            .route(
                "/api/v1/search",
                get(|| async {
                    Json(
                        json!([{"title":"Fixture Film 2025","guid":"fixture","indexerId":1,"protocol":"torrent","seeders":30}]),
                    )
                }),
            ),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    let mut app = app(settings(&fixture.url, root.path()), "movie");
    let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.mount(Rect::new(0, 0, 120, 32)).unwrap();
    loop {
        let visible = paint(&mut app, &mut screen);
        if visible.contains("1 of 1") && !visible.contains("Esc cancels") {
            break;
        }
        app.update().await;
    }
    let rows = paint(&mut app, &mut screen);
    let back = |mods: KeyModifiers, kind: KeyEventKind| {
        Event::Key(KeyEvent::new_with_kind_and_state(
            KeyCode::Char('g'),
            mods,
            kind,
            KeyEventState::NONE,
        ))
    };
    let layers = [
        (KeyCode::Enter, "infohash"),
        (KeyCode::Char('d'), "Grab 1 release?"),
        (KeyCode::Char('?'), "Keyboard shortcuts"),
        (KeyCode::Char('/'), "Ctrl+G/Esc leave box"),
    ];
    for (open, shown) in layers {
        app.event(key(open)).unwrap();
        let opened = paint(&mut app, &mut screen);
        assert!(opened.contains(shown), "{shown}: {opened}");
        // A release is not a press.
        app.event(back(KeyModifiers::CONTROL, KeyEventKind::Release))
            .unwrap();
        assert!(paint(&mut app, &mut screen).contains(shown), "{shown}");
        app.event(back(KeyModifiers::CONTROL, KeyEventKind::Press))
            .unwrap();
        let after = paint(&mut app, &mut screen);
        assert!(!after.contains(shown), "{shown}: {after}");
    }
    // A raw ESC held before Ctrl+G arrives as Alt: still one Back.
    app.event(key(KeyCode::Char('?'))).unwrap();
    app.event(back(
        KeyModifiers::CONTROL | KeyModifiers::ALT,
        KeyEventKind::Press,
    ))
    .unwrap();
    assert!(!paint(&mut app, &mut screen).contains("Keyboard shortcuts"));
    assert!(!app.exiting());
    assert_eq!(
        paint(&mut app, &mut screen).lines().nth(3),
        rows.lines().nth(3)
    );
}
