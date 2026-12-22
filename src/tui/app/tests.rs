use super::*;
use crate::{models::Release, tui::state::SearchOutcome};
use ratatui::{Terminal, backend::TestBackend};
use std::sync::atomic::{AtomicBool, Ordering};

fn fixture() -> (App, Arc<AtomicBool>, time::Date) {
    let settings = Settings {
        base_url: "http://127.0.0.1:1".parse().unwrap(),
        api_key: "fixture".into(),
        media_dir: None,
        movies_dir: None,
        movies_dir_explicit: false,
        tv_dir: None,
        tv_dir_explicit: false,
        history: false,
        history_path: None,
        tvmaze_url: None,
        tvmaze_cache_path: None,
        defaults: Default::default(),
    };
    let launch = Launch {
        query: "fixture".into(),
        browse: false,
        indexer: None,
        limit: 20u64.into(),
        show: None,
        filters: LaunchFilters::resolve(&settings.defaults, &settings.defaults, false, true, None),
        kind_explicit: false,
        no_color: true,
    };
    let mut app = App::new(launch, settings, LinkSession::default(), Handle::current()).unwrap();
    // Each filter/sort pass samples the clock for its suspect overlay.
    // Rendering can also read the clock, but cannot change that snapshot.
    let later = Arc::new(AtomicBool::new(false));
    let clock = later.clone();
    let today = time::macros::date!(2026 - 10 - 23);
    app.results.rows.set_clock(Box::new(move || {
        if clock.load(Ordering::Relaxed) {
            today.next_day().unwrap()
        } else {
            today
        }
    }));
    let releases = (0..20)
        .map(|i| {
            Release::from_payload(&serde_json::json!({
                "title": format!("Fixture {i} (2001)"), "guid": format!("id-{i}"),
                "protocol":"torrent", "indexerId":1, "seeders": 50-i,
            }))
            .unwrap()
        })
        .collect();
    app.session.show_cached(SearchOutcome::new(
        app.session.request().clone(),
        releases,
        None,
    ));
    app.restored();
    assert_eq!(app.results.rows.len(), 20);
    (app, later, today)
}

#[tokio::test]
async fn a_late_scan_invalidates_the_painted_review_if_the_pick_is_owned() {
    use crate::library::{LibraryIndex, LibraryScan};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let (mut app, _, _) = fixture();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    let press = |app: &mut App, key| {
        app.event(Event::Key(KeyEvent::new(
            KeyCode::Char(key),
            KeyModifiers::NONE,
        )))
        .unwrap();
    };
    app.controls.focus_results(true);
    app.paint(&mut terminal).unwrap();
    let title = app.results.current().unwrap().release.title.clone();
    press(&mut app, 'd');
    app.paint(&mut terminal).unwrap();
    assert!(terminal.backend().to_string().contains("y grab 1"));

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(&title)).unwrap();
    let scan = LibraryScan::new(LibraryIndex::scan(root.path()), None);
    let update = Update::Scan(app.jobs.scan_generation, Arc::new(scan), vec![]);
    assert!(app.apply(Message::Background(update)));
    press(&mut app, 'y');
    assert!(app.workflows.grabs().reports().is_empty());
    app.paint(&mut terminal).unwrap();
    assert!(
        terminal
            .backend()
            .to_string()
            .contains(&format!("owned — {title}"))
    );
}

#[tokio::test]
async fn grab_progress_reuses_the_table_until_a_new_checkmark_lands() {
    use crate::tui::grabbing::GrabMsg;
    let (mut app, _, _) = fixture();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    app.paint(&mut terminal).unwrap();
    let key = app
        .results
        .current()
        .unwrap()
        .release
        .content_key()
        .unwrap();
    let grab = |msg| Message::Workflow(WorkflowMsg::Grab(msg));

    assert!(app.apply(grab(GrabMsg::Progressed)));
    assert!(!app.chrome_dirty && app.results.table.is_some());
    assert!(app.apply(grab(GrabMsg::RowGrabbed(key.clone()))));
    assert!(app.results.table.is_none());
    app.paint(&mut terminal).unwrap();
    assert!(app.apply(grab(GrabMsg::RowGrabbed(key))));
    assert!(app.results.table.is_some());
}

#[tokio::test]
async fn resizing_only_refits_width_and_remeasures_the_viewport() {
    let (mut app, later, today) = fixture();
    app.results
        .move_cursor(crate::tui::controls::CursorMove::Last);
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
    app.paint(&mut terminal).unwrap();
    assert_eq!(app.results.top(), 0);
    later.store(true, Ordering::Relaxed);

    for (width, height, refit) in [(120, 16, false), (72, 16, true), (72, 24, false)] {
        app.event(Event::Resize(width, height)).unwrap();
        assert_eq!(app.results.table.is_none(), refit);
        assert_eq!(app.chrome_dirty, refit);
        terminal.backend_mut().resize(width, height);
        app.paint(&mut terminal).unwrap();
        assert!(app.results.table.is_some());
        assert!(app.results.top() > 0);
        assert_eq!(app.results.cursor, 19);
        assert_eq!(app.results.rows.today(), today);
    }

    app.filters.live_mut().effective.title_contains = "Fixture 19".into();
    app.derive(false);
    assert_eq!(app.results.rows.len(), 1);
    assert_eq!(app.results.rows.today(), today.next_day().unwrap());
}
