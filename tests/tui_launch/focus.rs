//! Something the user did not just ask for (a search landing or failing,
//! the startup probe failing) moves focus to the results only if the user
//! is not in a field they chose: typing there stays text, never a grab.
use super::*;
use axum::extract::Query;
use std::{collections::HashMap, sync::Mutex};

#[derive(Default)]
struct Wire {
    /// Every search's query, in order.
    searches: Mutex<Vec<String>>,
    grabs: AtomicUsize,
    probes: AtomicUsize,
    /// The held request arrived.
    entered: Notify,
    /// Let the held request answer.
    release: Notify,
}

/// A loopback Prowlarr whose search for `held` (or, with `held` empty, the
/// first indexer probe) waits for [`Wire::release`], then answers with
/// one release, or fails with `fail`.
async fn fixture(held: &'static str, fail: bool) -> (server::Server, Arc<Wire>) {
    let wire = Arc::new(Wire::default());
    let (probe, search, grab) = (wire.clone(), wire.clone(), wire.clone());
    let router = Router::new()
        .route(
            "/api/v1/indexer",
            get(move || {
                let wire = probe.clone();
                async move {
                    if wire.probes.fetch_add(1, Ordering::SeqCst) == 0 && held.is_empty() {
                        wire.entered.notify_one();
                        wire.release.notified().await;
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    Json(json!([{"id":1,"name":"Fixture","enable":true}])).into_response()
                }
            }),
        )
        .route(
            "/api/v1/search",
            get(move |Query(args): Query<HashMap<String, String>>| {
                let wire = search.clone();
                async move {
                    let query = args.get("query").cloned().unwrap_or_default();
                    wire.searches.lock().unwrap().push(query.clone());
                    if query == held {
                        wire.entered.notify_one();
                        wire.release.notified().await;
                        if fail {
                            return StatusCode::BAD_GATEWAY.into_response();
                        }
                    }
                    Json(json!([{
                        "title": "Fixture Film 2025 1080p", "guid": "fixture",
                        "indexerId": 1, "protocol": "torrent", "seeders": 30,
                    }]))
                    .into_response()
                }
            })
            .post(move || {
                let wire = grab.clone();
                async move {
                    wire.grabs.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            }),
        );
    (server::Server::start(router).await, wire)
}

async fn until(
    app: &mut App,
    screen: &mut Terminal<TestBackend>,
    state: &str,
    ready: impl Fn(&str) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !ready(&paint(app, screen)) {
            app.update().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("waiting for {state}: {}", paint(app, screen)));
}

/// Every message the answer brought is applied: nothing arrives for a
/// while, not even a spinner frame (one comes every 100ms while busy).
async fn idle(app: &mut App) {
    while tokio::time::timeout(Duration::from_millis(400), app.update())
        .await
        .is_ok()
    {}
}

fn landed(painted: &str) -> bool {
    painted.contains("Fixture Film")
        && painted.contains("1 of 1")
        && !painted.contains("Esc cancels")
}

fn failed(painted: &str) -> bool {
    painted.contains("search failed") && painted.contains("502")
}

fn ctrl(ch: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
}

fn typed(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.event(key(KeyCode::Char(ch))).unwrap();
    }
}

/// While the launch search is held, the user moves into a field with
/// `enter` and types `stu`; the search answers (or fails), then `dy`
/// finishes `study` there. `shows` checks the screen after that.
async fn typing_across_a_landing(
    case: &str,
    fail: bool,
    enter: &[Event],
    shows: impl Fn(&str) -> bool,
) -> Session {
    let (fixture, wire) = fixture("first", fail).await;
    let root = tempfile::tempdir().unwrap();
    let mut app = app(settings(&fixture.url, root.path()), "first");
    let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.mount(Rect::new(0, 0, 120, 32)).unwrap();
    wire.entered.notified().await;
    for event in enter {
        app.event(event.clone()).unwrap();
    }
    typed(&mut app, "stu");
    wire.release.notify_one();
    let answered = |p: &str| {
        if fail {
            failed(p)
        } else {
            p.contains("Fixture Film") || p.contains("not title match") || p.contains("row 1/1")
        }
    };
    until(
        &mut app,
        &mut screen,
        &format!("{case}: the answer"),
        answered,
    )
    .await;
    idle(&mut app).await;
    assert!(answered(&paint(&mut app, &mut screen)), "{case}");
    typed(&mut app, "dy");
    // A confirmation would have posted by now.
    idle(&mut app).await;
    assert_eq!(wire.grabs.load(Ordering::SeqCst), 0, "{case}: grabbed");
    let painted = paint(&mut app, &mut screen);
    assert!(shows(&painted), "{case}: {painted}");
    assert!(!painted.contains("Grab 1 release?"), "{case}: {painted}");
    assert_eq!(*wire.searches.lock().unwrap(), ["first"], "{case}");
    Session {
        app,
        screen,
        wire,
        _fixture: fixture,
        _root: root,
    }
}

struct Session {
    app: App,
    screen: Terminal<TestBackend>,
    wire: Arc<Wire>,
    _fixture: server::Server,
    _root: tempfile::TempDir,
}

fn query_line(painted: &str) -> &str {
    painted.lines().nth(1).unwrap()
}

#[tokio::test]
async fn a_search_answering_while_the_user_types_a_query_leaves_it_text() {
    for fail in [false, true] {
        let case = if fail { "failure" } else { "results" };
        let Session {
            mut app,
            mut screen,
            wire,
            _fixture,
            _root,
        } = typing_across_a_landing(case, fail, &[key(KeyCode::Char('/'))], |p| {
            query_line(p).contains("study") && p.contains("leave box")
        })
        .await;
        // Still the query field: Enter searches for what was typed.
        app.event(key(KeyCode::Enter)).unwrap();
        until(
            &mut app,
            &mut screen,
            &format!("{case}: the typed search"),
            |_| wire.searches.lock().unwrap().len() == 2,
        )
        .await;
        assert_eq!(*wire.searches.lock().unwrap(), ["first", "study"], "{case}");
        assert_eq!(wire.grabs.load(Ordering::SeqCst), 0, "{case}");
    }
}

#[tokio::test]
async fn a_search_answering_while_the_user_types_a_filter_leaves_it_text() {
    // The title field, and min seeders (a numeric field, where letters
    // are a draft to explain, not keys).
    let title = [ctrl('f')];
    typing_across_a_landing("title", false, &title, |p| p.contains("study")).await;
    let mut seeders = vec![key(KeyCode::Char('f'))];
    seeders.extend(std::iter::repeat_with(|| key(KeyCode::Tab)).take(6));
    typing_across_a_landing("min seeders", false, &seeders, |p| {
        p.contains("seed ≥ │study")
    })
    .await;
}

#[tokio::test]
async fn a_search_answering_with_a_dropdown_open_leaves_it_open() {
    let mut enter = vec![key(KeyCode::Char('f'))];
    enter.extend([key(KeyCode::Tab), key(KeyCode::Tab), key(KeyCode::Enter)]);
    let Session {
        mut app,
        mut screen,
        wire,
        _fixture,
        _root,
    } = typing_across_a_landing("protocol", false, &enter, |p| p.contains("usenet")).await;
    // The dropdown took the keys; Esc closes it, Esc again leaves the bar.
    app.event(key(KeyCode::Esc)).unwrap();
    app.event(key(KeyCode::Esc)).unwrap();
    assert!(!paint(&mut app, &mut screen).contains("usenet"));
    assert_eq!(wire.grabs.load(Ordering::SeqCst), 0);
}

/// Without the user in a field, a search lands on its results as before,
/// and d then y grab: also after the user went into the query and left it.
#[tokio::test]
async fn a_search_lands_on_its_results_when_the_user_is_not_in_a_field() {
    for wander in [false, true] {
        let (fixture, wire) = fixture("first", false).await;
        let root = tempfile::tempdir().unwrap();
        let mut app = app(settings(&fixture.url, root.path()), "first");
        let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
        app.mount(Rect::new(0, 0, 120, 32)).unwrap();
        wire.entered.notified().await;
        if wander {
            app.event(key(KeyCode::Char('/'))).unwrap();
            typed(&mut app, "stu");
            app.event(key(KeyCode::Esc)).unwrap();
        }
        wire.release.notify_one();
        until(&mut app, &mut screen, "the results", landed).await;
        app.event(key(KeyCode::Char('d'))).unwrap();
        assert!(paint(&mut app, &mut screen).contains("Grab 1 release?"));
        app.event(key(KeyCode::Char('y'))).unwrap();
        until(&mut app, &mut screen, "the grab", |p| {
            p.contains("1 grabbed")
        })
        .await;
        assert_eq!(wire.grabs.load(Ordering::SeqCst), 1, "wander {wander}");
        assert_eq!(*wire.searches.lock().unwrap(), ["first"]);
    }
}

/// The startup probe failing on the splash moves focus off the query (so
/// r retries), unless the user is typing a query there.
#[tokio::test]
async fn a_failed_probe_leaves_a_query_being_typed_on_the_splash() {
    for draft in [true, false] {
        let (fixture, wire) = fixture("", false).await;
        let root = tempfile::tempdir().unwrap();
        let mut app = app(settings(&fixture.url, root.path()), "");
        let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
        app.mount(Rect::new(0, 0, 120, 32)).unwrap();
        wire.entered.notified().await;
        if draft {
            typed(&mut app, "stu");
        }
        wire.release.notify_one();
        until(&mut app, &mut screen, "the probe failure", |p| {
            p.contains("502 while listing indexers")
        })
        .await;
        typed(&mut app, "dyr");
        let painted = paint(&mut app, &mut screen);
        if draft {
            assert!(query_line(&painted).contains("studyr"), "{painted}");
            assert!(!painted.contains("r retries"), "{painted}");
            assert_eq!(wire.probes.load(Ordering::SeqCst), 1);
        } else {
            assert!(!query_line(&painted).contains("dyr"), "{painted}");
            until(&mut app, &mut screen, "r retried the probe", |_| {
                wire.probes.load(Ordering::SeqCst) == 2
            })
            .await;
        }
        assert!(wire.searches.lock().unwrap().is_empty());
        assert_eq!(wire.grabs.load(Ordering::SeqCst), 0);
    }
}

/// A query recalled from history on the splash is the user's too: the
/// startup probe failing leaves focus there, so `q` extends it rather
/// than quitting, and Enter searches exactly what the field shows.
#[tokio::test]
async fn a_failed_probe_leaves_a_recalled_query_on_the_splash() {
    const SAVED: &str = "AAAAAAAAAAA";
    let (fixture, wire) = fixture("", false).await;
    let root = tempfile::tempdir().unwrap();
    let history = root.path().join("history");
    std::fs::write(&history, format!("[\"{SAVED}\"]\n")).unwrap();
    let mut settings = settings(&fixture.url, root.path());
    settings.history = true;
    settings.history_path = Some(history);
    let mut app = app(settings, "");
    let mut screen = Terminal::new(TestBackend::new(120, 32)).unwrap();
    app.mount(Rect::new(0, 0, 120, 32)).unwrap();
    wire.entered.notified().await;
    app.event(key(KeyCode::Up)).unwrap();
    let painted = paint(&mut app, &mut screen);
    assert!(query_line(&painted).contains(SAVED), "{painted}");
    wire.release.notify_one();
    until(&mut app, &mut screen, "the probe failure", |p| {
        p.contains("502 while listing indexers")
    })
    .await;
    typed(&mut app, "q");
    assert!(!app.exiting());
    let painted = paint(&mut app, &mut screen);
    assert!(
        query_line(&painted).contains(&format!("{SAVED}q")),
        "{painted}"
    );
    app.event(key(KeyCode::Enter)).unwrap();
    until(&mut app, &mut screen, "the search", |_| {
        !wire.searches.lock().unwrap().is_empty()
    })
    .await;
    assert_eq!(*wire.searches.lock().unwrap(), [format!("{SAVED}q")]);
    assert_eq!(wire.grabs.load(Ordering::SeqCst), 0);
    assert!(!app.exiting());
}
