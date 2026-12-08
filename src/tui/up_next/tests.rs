use super::*;
use crate::library::EpisodeIndex;
use crate::tui::dialogs::fake::{Fake, Harness, ch, key};
use crate::tui::dialogs::{Effect, Modal};
use serde_json::json;
use tempfile::TempDir;

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 1).expect("date")
}

/// The oracle's `_up_next_catalog`: a library and TVmaze catalog where
/// Alpha and Bravo are ready for S01E04.
fn catalog(fake: &Fake) -> (TempDir, Arc<LibraryScan>) {
    let (root, scan) = catalog_scan(fake);
    (root, Arc::new(scan))
}

fn rescan(root: &TempDir) -> Arc<LibraryScan> {
    Arc::new(LibraryScan::new(None, EpisodeIndex::scan(root.path())))
}

fn catalog_scan(fake: &Fake) -> (TempDir, LibraryScan) {
    let root = tempfile::tempdir().expect("library root");
    let episodes: Vec<_> = (1..=5)
        .map(|n| json!({"season": 1, "number": n, "airdate": if n <= 4 { "2026-10-20" } else { "2026-12-10" }}))
        .collect();
    let shows = [
        ("Alpha", Some("Running")),
        ("Bravo", Some("Running")),
        ("Ended", Some("Ended")),
        ("Upcoming", Some("Running")),
        ("Remake", Some("Running")),
        ("Remake", Some("Running")),
        ("Unknown", None),
    ];
    let mut state = fake.state();
    for (i, (name, status)) in shows.into_iter().enumerate() {
        let show = root.path().join(name);
        std::fs::create_dir_all(&show).expect("series folder");
        let owned: &[u32] = if name == "Upcoming" {
            &[1, 2, 3, 4]
        } else {
            &[1, 3]
        };
        for n in owned {
            std::fs::write(show.join(format!("{name}.S01E{n:02}.mkv")), "").expect("episode file");
        }
        state.tvmaze_catalog.push(json!({
            "name": name, "id": i + 1, "status": status, "_embedded": {"episodes": episodes},
        }));
    }
    let releases = ["Alpha", "Bravo", "Other"]
        .map(|name| {
            json!({"title": format!("{name} S01E04 1080p ENG"), "indexer": "Fixture One", "protocol": "torrent",
                "guid": name, "infoHash": name, "indexerId": 1, "seeders": 10, "size": 1_000_000_000u64})
        })
        .to_vec();
    state.search_payloads.insert(1, releases);
    drop(state);
    let index = EpisodeIndex::scan(root.path()).expect("tv index");
    (root, LibraryScan::new(None, Some(index)))
}

fn dialog(h: &Harness) -> &UpNext {
    match h.workflows.modals().iter().find_map(|m| match m {
        Modal::UpNext(up_next) => Some(up_next),
        _ => None,
    }) {
        Some(up_next) => up_next,
        None => panic!("Up Next is not open"),
    }
}

fn checking(h: &Harness) -> bool {
    dialog(h).checking.is_some()
}

fn tvmaze_requests(fake: &Fake) -> usize {
    fake.state().tvmaze_requests
}

// Oracle: test_up_next_searches_only_ready_shows_and_keeps_exact_listings.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn up_next_checks_dates_then_searches_only_ready_shows() {
    let fake = Fake::start().await;
    let (root, library) = catalog(&fake);
    fake.state().failing_indexers.insert(2);
    let mut h = Harness::new(&fake, true, 80, 24);
    assert!(
        h.workflows
            .open_up_next(Some(&library), false, today(), None)
            .is_empty()
    );
    assert!(h.text().contains("Search all ready"));
    assert_eq!(tvmaze_requests(&fake), 0, "opening never contacts TVmaze");

    fake.state().tvmaze_status = 429;
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("rate limit"));
    assert_eq!(tvmaze_requests(&fake), 1, "a rate limit stops the run");
    assert!(fake.state().searches.is_empty());

    fake.state().tvmaze_status = 200;
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    let text = h.text();
    for label in [
        "Alpha",
        "ready S01E04",
        "older gaps: S01E02",
        "upcoming S01E05",
        "no unique matching series",
        "caught up",
        "running status unknown",
    ] {
        assert!(text.contains(label), "{label}: {text}");
    }
    h.press(&[ch('i')]);
    assert!(matches!(
        h.workflows.modals().top(),
        Some(Modal::ScheduleDetails(_))
    ));
    assert!(h.text().contains("2026-12-10"));
    h.press(&[key(KeyCode::Esc), ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(fake.search_queries(), ["Alpha S01E04", "Bravo S01E04"]);
    assert!(
        fake.state()
            .searches
            .iter()
            .all(|(_, _, categories)| categories == &["5000"])
    );
    assert!(h.text().contains("1 indexer(s) failed"));
    assert!(fake.posts().is_empty());

    h.press(&[key(KeyCode::Enter)]);
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("{:?}", h.effects)
    };
    let titles: Vec<_> = outcome.releases().map(|r| r.title.clone()).collect();
    assert_eq!(titles, ["Alpha S01E04 1080p ENG"], "only the exact episode");
    assert_eq!(outcome.failures.len(), 1);
    assert!(!h.workflows.is_open());

    // Reopening reuses the session rows and cached results without requests.
    let (checks, searches) = (tvmaze_requests(&fake), fake.state().searches.len());
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[key(KeyCode::Down), key(KeyCode::Enter)]);
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("{:?}", h.effects)
    };
    assert_eq!(
        outcome.releases().next().map(|r| r.title.as_str()),
        Some("Bravo S01E04 1080p ENG")
    );
    assert_eq!(
        (tvmaze_requests(&fake), fake.state().searches.len()),
        (checks, searches)
    );

    // A rescanned library is a new snapshot: the rows start over.
    let rescanned = rescan(&root);
    h.workflows
        .open_up_next(Some(&rescanned), false, today(), None);
    assert!(!h.text().contains("ready S01E04"));
}

// Oracle: test_up_next_disabled_never_contacts_tvmaze_or_prowlarr_search.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn up_next_says_why_it_cannot_open() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, false, 80, 24);
    let toast = |effects: Vec<Effect>| match &effects[..] {
        [
            Effect::Notify {
                message,
                warning: false,
                ..
            },
        ] => message.clone(),
        other => panic!("{other:?}"),
    };
    let disabled = toast(
        h.workflows
            .open_up_next(Some(&library), false, today(), None),
    );
    assert_eq!(disabled, "Up Next needs air dates; TVmaze is disabled.");
    let mut h = Harness::new(&fake, true, 80, 24);
    let scanning = toast(
        h.workflows
            .open_up_next(Some(&library), true, today(), None),
    );
    assert_eq!(
        scanning,
        "Library scan in progress; try Up Next when it finishes."
    );
    let empty = Arc::new(LibraryScan::new(None, None));
    let unreadable = toast(h.workflows.open_up_next(Some(&empty), false, today(), None));
    assert_eq!(
        unreadable,
        "Up Next needs a readable TV library with series folders."
    );
    assert!(!h.workflows.is_open());
    assert_eq!(tvmaze_requests(&fake), 0);
    assert!(fake.state().searches.is_empty() && fake.posts().is_empty());
}

// Oracle: test_up_next_cancel_drops_queued_shows_and_stale_replies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_cancels_the_queue_and_drops_stale_replies() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 120, 35);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    fake.hold_searches();
    h.press(&[ch('a')]);
    fake.wait_searches(1).await;
    h.press(&[key(KeyCode::Esc)]);
    assert!(h.text().contains("Search cancelled"));
    fake.search_permits.add_permits(8);
    h.settle().await;
    assert_eq!(fake.search_queries(), ["Alpha S01E04"]);
    assert!(!h.text().contains("exact listings"));
    h.press(&[key(KeyCode::Esc)]);
    assert!(!h.workflows.is_open() && fake.posts().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn esc_cancels_a_date_check_and_ignores_its_late_replies() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 80, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    fake.hold_tvmaze();
    h.press(&[ch('r')]);
    fake.wait_tvmaze(1).await;
    assert!(h.text().contains("Esc cancels"));
    h.press(&[key(KeyCode::Esc)]);
    assert!(h.text().contains("Schedule check cancelled"));
    fake.tvmaze_permits.add_permits(64);
    h.settle().await;
    assert!(!h.text().contains("ready S01E04"));
    assert_eq!(
        tvmaze_requests(&fake),
        1,
        "the cancelled run asks no more shows"
    );
}

// A worker panic surfaces only while its check is the open dialog's
// current run; a cancelled, replaced or closed run's panic is stale.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_current_checks_panic_surfaces() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    fake.hold_tvmaze();
    let mut h = Harness::new(&fake, true, 80, 24);
    let panicked = |check| {
        WorkflowMsg::UpNext(UpNextMsg::Panicked {
            check,
            panic: Box::new("check bug"),
        })
    };
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    let current = dialog(&h)
        .checking
        .as_ref()
        .map(|c| c.id)
        .expect("a running check");
    h.press(&[key(KeyCode::Esc)]);
    assert!(h.workflows.apply(panicked(current)).is_empty(), "cancelled");
    h.press(&[ch('r')]);
    let replacement = dialog(&h)
        .checking
        .as_ref()
        .map(|c| c.id)
        .expect("a running check");
    assert_ne!(replacement, current);
    assert!(h.workflows.apply(panicked(current)).is_empty(), "replaced");
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        h.workflows.apply(panicked(replacement))
    }));
    let payload = caught.expect_err("the current check's panic surfaces");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"check bug"));
    h.press(&[key(KeyCode::Esc), key(KeyCode::Esc)]);
    assert!(!h.workflows.is_open());
    assert!(
        h.workflows.apply(panicked(replacement)).is_empty(),
        "closed"
    );
    fake.tvmaze_permits.add_permits(64);
}

#[test]
fn episode_labels_pad_to_two_digits_and_keep_large_numbers() {
    assert_eq!(episode_label(&Episode::new(1, 4)), "S01E04");
    assert_eq!(episode_label(&Episode::new(12, 123)), "S12E123");
}

// R1 / oracle pilot: the screen binds plain `r`, `i`, `a` and Esc; Ctrl+R,
// Alt+A and friends are other keys. The show list wraps like OptionList.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn up_next_binds_plain_keys_and_its_list_wraps() {
    use crossterm::event::{KeyEvent, KeyModifiers};
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 80, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    let mods = [
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SUPER,
    ];
    for code in ['r', 'a', 'i']
        .map(KeyCode::Char)
        .into_iter()
        .chain([KeyCode::Esc, KeyCode::Enter])
    {
        for m in mods {
            h.press(&[KeyEvent::new(code, m)]);
        }
    }
    h.settle().await;
    assert!(!checking(&h));
    assert_eq!(tvmaze_requests(&fake), 0, "Ctrl+R checks nothing");
    assert!(matches!(h.workflows.modals().top(), Some(Modal::UpNext(_))));
    assert!(h.effects.is_empty(), "{:?}", h.effects);
    let rows = dialog(&h).library.rows.len();
    assert_eq!(dialog(&h).highlighted(), 0);
    h.press(&[key(KeyCode::Up)]);
    assert_eq!(dialog(&h).highlighted(), rows - 1);
    h.press(&[key(KeyCode::Down)]);
    assert_eq!(dialog(&h).highlighted(), 0);
    h.press(&[key(KeyCode::PageUp)]);
    assert_eq!(dialog(&h).highlighted(), 0, "pages do not wrap");
}

// R1 / oracle: an aired episode past u32 is still a target: the oracle
// searches it and lands an exact, empty result that Enter opens; there is
// no phantom row that never searches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_episode_past_u32_searches_and_lands_an_openable_empty_result() {
    let fake = Fake::start().await;
    let root = tempfile::tempdir().expect("library root");
    let show = root.path().join("Huge");
    std::fs::create_dir_all(&show).expect("series folder");
    std::fs::write(show.join("Huge.S01E01.mkv"), "").expect("episode file");
    {
        let mut state = fake.state();
        state.tvmaze_catalog.push(json!({
            "name": "Huge", "id": 1, "status": "Running", "_embedded": {"episodes": [
                {"season": 1, "number": 1, "airdate": "2026-10-01"},
                {"season": 1, "number": 9_999_999_999u64, "airdate": "2026-10-20"},
            ]},
        }));
        state.search_payloads.insert(1, vec![json!({
            "title": "Huge S01E01 1080p", "indexer": "Fixture One", "protocol": "torrent",
            "guid": "h", "infoHash": "h", "indexerId": 1, "seeders": 10, "size": 1_000_000_000u64,
        })]);
    }
    let library = Arc::new(LibraryScan::new(None, EpisodeIndex::scan(root.path())));
    let mut h = Harness::new(&fake, true, 80, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("ready S01E9999999999"), "{}", h.text());
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(fake.search_queries(), ["Huge S01E9999999999"]);
    assert!(
        h.text().contains("S01E9999999999 · 0 exact listings"),
        "{}",
        h.text()
    );
    h.press(&[key(KeyCode::Enter)]);
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("{:?}", h.effects)
    };
    assert!(outcome.is_empty());
    assert_eq!(fake.search_queries().len(), 1, "the cached result opens");
}

/// The oracle pilot's shows: `Q00`…`Q29`, each a space, `x.` and 75 `y`s.
fn dotted_library() -> (TempDir, Arc<LibraryScan>) {
    let root = tempfile::tempdir().expect("library root");
    for i in 0..30 {
        let name = format!("Q{i:02} x.{}", "y".repeat(75));
        let show = root.path().join(&name);
        std::fs::create_dir_all(&show).expect("series folder");
        std::fs::write(show.join("S01E01.mkv"), "").expect("episode file");
    }
    let library = rescan(&root);
    (root, library)
}

/// (highlighted, first rendered row in view) after drawing.
fn view(h: &mut Harness) -> (usize, usize) {
    let _ = h.screen();
    (dialog(h).highlighted(), dialog(h).list.offset())
}

// R2 / oracle pilot (Textual 7.5 compact `OptionList#up-next-shows`): at
// 80×24 the list shows 15 rows of 71 cells, 3 rows per show, so pages land
// on 5, 10, then 5; a resize keeps the scroll row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn up_next_pages_by_the_rows_textual_renders_and_keeps_them_on_resize() {
    let fake = Fake::start().await;
    let (_root, library) = dotted_library();
    let mut h = Harness::new(&fake, true, 80, 24);
    assert!(
        h.workflows
            .open_up_next(Some(&library), false, today(), None)
            .is_empty()
    );
    assert!(h.text().contains("Q00"), "{}", h.text());
    let mut trail = Vec::new();
    for code in [KeyCode::PageDown, KeyCode::PageDown, KeyCode::PageUp] {
        h.press(&[key(code)]);
        trail.push(view(&mut h));
    }
    assert_eq!(trail, [(5, 3), (10, 18), (5, 15)]);
    h.press(&[key(KeyCode::Esc)]);

    let mut h = Harness::new(&fake, true, 100, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[key(KeyCode::End)]);
    assert_eq!(view(&mut h), (29, 44));
    h.cx = crate::tui::dialogs::ModalCx {
        width: 80,
        height: 24,
    };
    assert_eq!(view(&mut h), (29, 44), "Textual keeps the scroll row");
}
