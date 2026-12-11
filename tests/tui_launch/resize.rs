//! A resize and a taller details pane must keep the active listing on screen.
use super::*;
use ratatui::style::{Color, Modifier};

fn cursor_marker(screen: &Terminal<TestBackend>) -> Option<String> {
    let b = screen.backend().buffer();
    (0..b.area.height).find_map(|y| {
        let line = (0..b.area.width)
            .filter_map(|x| {
                let cell = &b[(x, y)];
                (cell.bg == Color::DarkGray || cell.modifier.contains(Modifier::REVERSED))
                    .then_some(cell.symbol())
            })
            .collect::<String>();
        let i = line.find("Item")?;
        Some(line[i..].chars().take(6).collect())
    })
}

#[tokio::test]
async fn details_and_resizes_keep_the_same_result_in_view_without_refetching() {
    let calls = Arc::new(AtomicUsize::new(0));
    let n = calls.clone();
    let search = move || {
        n.fetch_add(1, Ordering::SeqCst);
        async {
            let rows: Vec<_> = (0..40).map(|i| {
                // Each listing remains identifiable when details leave the table
                // a single body row and keeping its cursor visible requires scrolling.
                let title = format!("Item{i:02} extended chapter notes {} 1080p WEB-DL", "appendix ".repeat(12));
                json!({"title":title,"protocol":"torrent","seeders":80-i,"guid":format!("item-{i}"),"indexerId":1})
            }).collect();
            Json(rows)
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
    let mut app = app(settings(&fixture.url, root.path()), "items");
    let mut screen = Terminal::new(TestBackend::new(120, 40)).unwrap();
    app.mount(Rect::new(0, 0, 120, 40)).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let visible = paint(&mut app, &mut screen);
            if visible.contains("of 40")
                && !visible.contains("Esc cancels")
                && cursor_marker(&screen).is_some()
            {
                break;
            }
            app.update().await;
        }
    })
    .await
    .expect("settled table must have a visibly focused row");
    let first = cursor_marker(&screen).unwrap();
    for _ in 0..3 {
        app.event(key(KeyCode::Down)).unwrap();
    }
    paint(&mut app, &mut screen);
    let selected = cursor_marker(&screen).unwrap();
    assert_ne!(selected, first);
    app.event(key(KeyCode::Enter)).unwrap();
    for (width, height) in [(120, 40), (80, 24), (74, 19), (138, 43)] {
        app.event(Event::Resize(width, height)).unwrap();
        screen.backend_mut().resize(width, height);
        let visible = paint(&mut app, &mut screen);
        assert_eq!(
            cursor_marker(&screen).as_ref(),
            Some(&selected),
            "cursor at {width}x{height}"
        );
        assert!(visible.lines().last().unwrap().contains("help"));
        if height >= 24 {
            assert!(
                visible.contains("infohash"),
                "open details at {width}x{height}"
            );
        }
        assert!(
            screen
                .backend()
                .buffer()
                .content
                .iter()
                .all(|c| c.fg == Color::Reset && c.bg == Color::Reset)
        );
    }
    app.event(key(KeyCode::Esc)).unwrap();
    paint(&mut app, &mut screen);
    assert_eq!(cursor_marker(&screen).as_ref(), Some(&selected));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
