//! The idle splash: status, actionable keys, an Up Next line that offers
//! Ctrl+N only when it can open, and recent queries only with history on.
//! Prowlarr and TVmaze are loopback fixtures; libraries and history are
//! synthetic temp files.
use super::*;

async fn prowlarr(ok: bool) -> server::Server {
    server::Server::start(Router::new().route(
        "/api/v1/indexer",
        get(move || async move {
            if ok {
                Json(json!([{"id":1,"name":"Fixture","enable":true}])).into_response()
            } else {
                StatusCode::BAD_GATEWAY.into_response()
            }
        }),
    ))
    .await
}

async fn settle(
    app: &mut App,
    screen: &mut Terminal<TestBackend>,
    done: impl Fn(&str) -> bool,
) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let painted = paint(app, screen);
        if done(&painted) {
            return painted;
        }
        assert!(
            tokio::time::timeout_at(deadline, app.update())
                .await
                .is_ok(),
            "splash never settled: {painted}"
        );
    }
}

fn ready(painted: &str) -> bool {
    painted.contains("prowlarr ok")
        && painted.contains("library ")
        && !painted.contains("library scanning")
}

#[tokio::test]
async fn recent_queries_show_newest_first_bounded_sanitized_and_only_with_history_on() {
    let fixture = prowlarr(true).await;
    let root = tempfile::tempdir().unwrap();
    let history = root.path().join("history");
    let long = format!("long {}", "x".repeat(200));
    std::fs::write(
        &history,
        serde_json::to_string(&[
            "oldest",
            "second",
            "evil\u{1b}[31mred",
            long.as_str(),
            "newest",
        ])
        .unwrap(),
    )
    .unwrap();
    for enabled in [true, false] {
        let mut cfg = settings(&fixture.url, root.path());
        cfg.history = enabled;
        cfg.history_path = Some(history.clone());
        let mut app = app(cfg, "");
        let mut screen = Terminal::new(TestBackend::new(80, 24)).unwrap();
        app.mount(Rect::new(0, 0, 80, 24)).unwrap();
        let painted = settle(&mut app, &mut screen, ready).await;
        let lines: Vec<_> = painted.lines().collect();
        assert_eq!(painted.matches("trova").count(), 1, "{painted}");
        assert_eq!(painted.contains("Ctrl+R history"), enabled, "{painted}");
        if !enabled {
            assert!(!painted.contains("Recent searches"), "{painted}");
            assert!(!painted.contains("newest"), "{painted}");
            continue;
        }
        let at = lines
            .iter()
            .position(|l| l.trim() == "Recent searches")
            .expect(&painted);
        assert!(lines[at - 1].trim().is_empty(), "{painted}");
        let shown: Vec<_> = lines[at + 1..=at + 3].iter().map(|l| l.trim()).collect();
        assert_eq!(shown[0], "newest");
        assert!(
            shown[1].starts_with("long xxx") && shown[1].ends_with('…'),
            "{painted}"
        );
        assert_eq!(
            shown[2], "evil [31mred",
            "control bytes never reach the terminal"
        );
        assert!(!painted.contains("second") && !painted.contains("oldest"));
        assert!(!painted.contains('\u{1b}'));
        // A dialog hides them; dismissing it brings them back.
        app.event(Event::Key(KeyEvent::new(
            KeyCode::Char('r'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
        let covered = paint(&mut app, &mut screen);
        assert!(covered.contains("Search history"), "{covered}");
        assert!(!covered.contains("Recent searches"), "{covered}");
        app.event(key(KeyCode::Esc)).unwrap();
        let back = paint(&mut app, &mut screen);
        assert!(!back.contains("Search history"), "{back}");
        assert_eq!(back, painted, "recents return once the dialog closes");
        // The query keeps focus: typed text goes to it.
        app.event(Event::Paste("typed".into())).unwrap();
        assert!(
            paint(&mut app, &mut screen)
                .lines()
                .nth(1)
                .unwrap()
                .contains("typed")
        );
        // The advertised browse path: Ctrl+G leaves the query, b browses.
        app.event(Event::Key(KeyEvent::new(
            KeyCode::Char('g'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
        app.event(key(KeyCode::Char('b'))).unwrap();
        let browsing = paint(&mut app, &mut screen);
        assert!(browsing.contains("pick category"), "{browsing}");
    }
}

#[tokio::test]
async fn up_next_is_offered_only_when_it_can_open_and_otherwise_says_why() {
    let fixture = prowlarr(true).await;
    // A TVmaze URL that is never contacted: the splash does not check.
    let tvmaze: url::Url = "http://127.0.0.1:9/".parse().unwrap();
    let root = tempfile::tempdir().unwrap();
    let shows = root.path().join("TV Shows");
    std::fs::create_dir_all(shows.join("Alpha")).unwrap();
    std::fs::write(shows.join("Alpha/Alpha S01E01.mkv"), []).unwrap();
    let empty = root.path().join("Empty TV");
    std::fs::create_dir_all(&empty).unwrap();
    let cases = [
        (
            None,
            Some(shows.clone()),
            "Up Next off — TVmaze is disabled",
        ),
        (
            Some(tvmaze.clone()),
            None,
            "Up Next off — no TV library configured",
        ),
        (
            Some(tvmaze.clone()),
            Some(root.path().join("missing")),
            "Up Next off — TV library is not readable",
        ),
        (
            Some(tvmaze.clone()),
            Some(empty),
            "Up Next off — TV library has no series folders",
        ),
        (
            Some(tvmaze),
            Some(shows),
            "Ctrl+N Up Next — check running shows",
        ),
    ];
    for (tvmaze_url, tv_dir, expected) in cases {
        let mut cfg = settings(&fixture.url, root.path());
        cfg.tvmaze_url = tvmaze_url;
        cfg.tv_dir = tv_dir;
        let scans = cfg.tvmaze_url.is_some() && cfg.tv_dir.is_some();
        let mut app = app(cfg, "");
        // Wide enough that the footer would show the Ctrl+N hint.
        let mut screen = Terminal::new(TestBackend::new(160, 24)).unwrap();
        app.mount(Rect::new(0, 0, 160, 24)).unwrap();
        let offered = |painted: &str| {
            let footer = painted.lines().last().unwrap();
            (
                painted.contains("Ctrl+N"),
                footer.contains("Ctrl+N up next"),
            )
        };
        if scans {
            // The scan's result waits in the mailbox until update().
            let pending = paint(&mut app, &mut screen);
            assert!(
                pending.contains("Up Next — opens after the library scan"),
                "{pending}"
            );
            assert_eq!(offered(&pending), (false, false), "{pending}");
        }
        let painted = settle(&mut app, &mut screen, ready).await;
        assert!(painted.contains(expected), "{expected}: {painted}");
        if expected.starts_with("Ctrl+N") {
            assert_eq!(offered(&painted), (true, true), "{painted}");
            continue;
        }
        assert_eq!(offered(&painted), (false, false), "{expected}: {painted}");
        assert!(!painted.contains("check running shows"), "{painted}");
        // Unhinted, Ctrl+N still runs and says why it cannot open.
        app.event(Event::Key(KeyEvent::new(
            KeyCode::Char('n'),
            KeyModifiers::CONTROL,
        )))
        .unwrap();
        let explained = paint(&mut app, &mut screen);
        assert!(explained.contains("Up Next needs"), "{explained}");
    }
}

#[tokio::test]
async fn short_screens_keep_status_and_keys_and_a_failed_probe_offers_retry() {
    let ok = prowlarr(true).await;
    let failing = prowlarr(false).await;
    let root = tempfile::tempdir().unwrap();
    let history = root.path().join("history");
    std::fs::write(&history, r#"["alpha","beta","gamma"]"#).unwrap();
    for (width, height) in [(64, 9), (80, 16), (100, 24), (120, 30), (160, 40)] {
        for fixture in [&ok, &failing] {
            let mut cfg = settings(&fixture.url, root.path());
            cfg.history = true;
            cfg.history_path = Some(history.clone());
            let mut app = app(cfg, "");
            let mut screen = Terminal::new(TestBackend::new(width, height)).unwrap();
            app.mount(Rect::new(0, 0, width, height)).unwrap();
            let failed = std::ptr::eq(fixture, &failing);
            let painted = settle(&mut app, &mut screen, |p| {
                (p.contains("prowlarr ok") || p.contains("502")) && !p.contains("library scanning")
            })
            .await;
            let case = format!("{width}x{height} failed={failed}: {painted}");
            if failed {
                assert!(painted.contains("✗ prowlarr:"), "{case}");
                assert!(painted.contains("r retries"), "{case}");
                if height >= 16 {
                    assert!(painted.contains("trova --doctor"), "{case}");
                }
            } else {
                assert!(painted.contains("✓ prowlarr ok · 1 indexer ·"), "{case}");
            }
            assert!(painted.contains("library check off"), "{case}");
            assert!(
                painted.contains("Search indexers — Enter runs it"),
                "{case}"
            );
            assert!(painted.contains("b browse a category"), "{case}");
            assert_eq!(painted.contains("Ctrl+G then b"), !failed, "{case}");
            assert_eq!(painted.contains("? help"), failed, "{case}");
            assert!(painted.contains("Up Next off"), "{case}");
            if height >= 24 {
                assert!(painted.contains("██████████  ████████"), "{case}");
                assert!(painted.contains("hand them back"), "{case}");
            } else if height == 16 {
                assert!(painted.contains("▀█▀ █▀█"), "{case}");
                assert!(painted.contains(" █  █▀▄"), "{case}");
                assert!(painted.contains("alpha"), "{case}");
            } else {
                assert!(!painted.contains('█'), "{case}");
                assert!(
                    !painted.contains("hand them back"),
                    "branding gives way: {case}"
                );
            }
            if height >= 24 {
                assert!(painted.contains("gamma"), "{case}");
            }
            // NO_COLOR: meaning survives as text, with no colour on any cell.
            let buf = screen.backend().buffer();
            assert!(
                buf.content
                    .iter()
                    .all(|c| c.fg == ratatui::style::Color::Reset
                        && c.bg == ratatui::style::Color::Reset),
                "{case}"
            );
        }
    }
}
