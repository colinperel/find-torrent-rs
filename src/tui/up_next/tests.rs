use super::*;
use crate::library::EpisodeIndex;
use crate::tui::dialogs::fake::{Fake, Harness, ch, key};
use crate::tui::dialogs::{Effect, Modal, WorkflowMsg};
use serde_json::json;
use std::time::Duration;
use tempfile::TempDir;

fn today() -> Date {
    time::macros::date!(2026 - 11 - 01)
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

fn grabbed<const N: usize>(h: &mut Harness, coverages: [ReleaseCoverage; N]) {
    h.workflows
        .mark_up_next_grabbed(coverages.map(|c| (c, today())).into());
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
    dialog(h).check.id().is_some()
}

fn tvmaze_requests(fake: &Fake) -> usize {
    fake.state().tvmaze_requests
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_shows_are_not_counted_as_caught_up_or_ended() {
    let fake = Fake::start().await;
    let root = tempfile::tempdir().unwrap();
    for n in 0..85 {
        let name = if n == 0 {
            "American Horror Story".into()
        } else {
            format!("Series {n:02}")
        };
        let folder = root.path().join(&name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name} S13E10.mkv")), []).unwrap();
    }
    let library = rescan(&root);
    let mut h = Harness::new(&fake, true, 80, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    let initial = h.text();
    assert!(initial.contains("Unchecked (85)"), "{initial}");
    assert!(!initial.contains("caught up") && !initial.contains("ended"));
    assert!(!initial.contains("search all") && !initial.contains("i dates"));
    h.press(&[ch('i'), ch('a')]);
    assert_eq!(
        h.text(),
        initial,
        "no dates or searches for a pending heading"
    );

    // Hold the worker and deliver a deterministic partial run via its mailbox.
    fake.hold_tvmaze();
    h.press(&[ch('r')]);
    let check = dialog(&h).check.id().unwrap();
    for row in 0..25 {
        let name = &dialog(&h).library.rows[row].name;
        let schedule = if row == 0 {
            ShowSchedule::new(
                name,
                (1..=123)
                    .map(|n| Episode::new(1, n))
                    .chain((10..=13).map(|n| Episode::new(13, n)))
                    .map(|ep| (ep, today()))
                    .collect(),
                Some("Running".into()),
                Default::default(),
            )
        } else {
            ShowSchedule::new(
                name,
                Default::default(),
                Some("Ended".into()),
                Default::default(),
            )
        };
        h.workflows.apply(WorkflowMsg::UpNext(UpNextMsg::Checked {
            check,
            row,
            result: Ok(Some(schedule)),
            n: row + 1,
            total: 85,
        }));
    }
    let partial = h.text();
    for label in [
        "Checked 25/85",
        "60 pending",
        "Unchecked (60)",
        "24 ended",
        "Ctrl+G/Esc cancel",
        "READY American Horror Story · S13E11–E13",
        "123 older gaps",
    ] {
        assert!(partial.contains(label), "missing {label}: {partial}");
    }
    assert!(!partial.contains("S01E01") && !partial.contains("ready S13"));
    assert!(!partial.contains("search all") && !partial.contains("Enter search"));
    h.press(&[key(KeyCode::Enter), ch('a'), key(KeyCode::Esc)]);
    assert!(fake.search_queries().is_empty() && fake.posts().is_empty());
    let cancelled = h.text();
    assert!(
        cancelled.contains("60 pending") && cancelled.contains("Enter search"),
        "{cancelled}"
    );
    h.press(&[ch('i')]);
    assert!(h.text().contains("S01E01"));
    h.press(&[ch('G')]);
    assert!(h.text().contains("S01E123"));
    h.press(&[key(KeyCode::Enter), ch('j')]);
    let heading = h.text();
    assert!(heading.contains("Enter/Space/z expand"), "{heading}");
    assert!(!heading.contains("i dates") && !heading.contains("Enter search"));
    h.press(&[ch(' '), ch('j')]);
    assert_eq!(dialog(&h).highlighted_row().unwrap().name, "Series 25");
    h.press(&[ch('z'), ch('j'), key(KeyCode::Enter), ch('j')]);
    assert_eq!(dialog(&h).highlighted_row().unwrap().name, "Series 01");
    assert!(!h.text().contains("Series 25"), "unchecked stays collapsed");
    fake.tvmaze_permits.add_permits(1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_selected_series_survives_regrouping_and_forced_refresh() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('j'), ch('j'), ch('r')]);
    h.until(|h| !checking(h)).await;
    assert_eq!(dialog(&h).highlighted_row().unwrap().name, "Bravo");

    // The selected show moves out of READY when its status changes. Its
    // neighbours must not inherit Enter's search or open action.
    fake.state().tvmaze_catalog[1]["status"] = json!("Ended");
    h.press(&[ch('R')]);
    let refreshing = h.text();
    assert!(
        refreshing.contains("6 to refresh") && !refreshing.contains("Unchecked"),
        "{refreshing}"
    );
    h.until(|h| !checking(h)).await;
    assert_eq!(dialog(&h).highlighted_row().unwrap().name, "Bravo");
    let refreshed = h.text();
    assert!(
        refreshed.contains("2 ended") && refreshed.contains("i dates"),
        "{refreshed}"
    );
    assert!(!refreshed.contains("Enter search") && !refreshed.contains("Enter open"));
    h.press(&[key(KeyCode::Enter)]);
    assert!(!dialog(&h).busy() && h.effects.is_empty());
    assert!(fake.search_queries().is_empty() && fake.posts().is_empty());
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
    assert!(h.text().contains("Unchecked (6)"));
    assert!(!h.text().contains("search all ready"));
    assert_eq!(tvmaze_requests(&fake), 0, "opening never contacts TVmaze");

    // Persistent 429 retries bounded times and stops cleanly.
    fake.state().tvmaze_status = 429;
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("rate limit"));
    assert_eq!(
        tvmaze_requests(&fake),
        4,
        "persistent 429 retries then stops"
    );
    assert!(fake.state().searches.is_empty());

    // Transient 429 waits, retries automatically, and completes the full check.
    fake.state().tvmaze_status = 200;
    fake.state().tvmaze_rate_limits = 2;
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    let text = h.text();
    for label in [
        "READY Alpha",
        "S01E04 · 1 older gap",
        "upcoming S01E05",
        "READY Bravo",
        "Other (4) · 1 caught up · 1 ended · 2 issues",
        "a search all ready",
    ] {
        assert!(text.contains(label), "{label}: {text}");
    }
    assert!(
        !text.contains("no unique matching series"),
        "other shows are collapsed by default once ready shows exist"
    );
    // `z` expands the collapsed section to reveal caught up / ended / unmatched shows.
    h.press(&[ch('z')]);
    let expanded = h.text();
    for label in [
        "no unique matching series",
        "caught up",
        "running status unknown",
    ] {
        assert!(expanded.contains(label), "{label}: {expanded}");
    }
    h.press(&[ch('z')]);
    h.press(&[ch('i')]);
    assert!(matches!(
        h.workflows.modals().top(),
        Some(Modal::ScheduleDetails(_))
    ));
    assert!(h.text().contains("2026-12-10") && h.text().contains("S01E02"));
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
    assert!(h.text().contains("SEARCHED Alpha"));
    assert!(!h.text().contains("search all ready"));
    assert!(h.text().contains("Enter open results"));
    assert!(fake.posts().is_empty());

    h.press(&[key(KeyCode::Enter)]);
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("{:?}", h.effects)
    };
    let titles: Vec<_> = outcome.releases().map(|r| r.title.clone()).collect();
    assert_eq!(titles, ["Alpha S01E04 1080p ENG"], "only the exact episode");
    assert_eq!(outcome.status.indexers.failures.len(), 1);
    assert!(!h.workflows.is_open());

    // Marking Alpha grabbed shows `✓` and reduces the header ready count from 2 to 1.
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(2)
    );
    let alpha_coverage =
        crate::library::release_coverage(&titles[0]).expect("Alpha episode coverage");
    grabbed(&mut h, [alpha_coverage]);
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(1)
    );

    // Reopening reuses the session rows and cached results without requests,
    // and auto-advances the cursor past the just-grabbed Alpha onto Bravo.
    let (checks, searches) = (tvmaze_requests(&fake), fake.state().searches.len());
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    let reopened = h.text();
    assert!(
        reopened.contains("✓ Alpha") && reopened.contains("grabbed"),
        "{reopened}"
    );
    h.press(&[key(KeyCode::Enter)]);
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
    assert!(!h.text().contains("S01E04"));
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

#[tokio::test]
async fn a_grab_retargets_the_active_search_and_skips_a_submitted_queued_show() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    {
        let mut state = fake.state();
        state.indexers.truncate(1);
        state.tvmaze_catalog[0]["_embedded"]["episodes"][4]["airdate"] = json!("2026-10-30");
    }
    let mut h = Harness::new(&fake, true, 80, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    fake.hold_searches();
    h.press(&[ch('a')]);
    fake.wait_searches(1).await;
    assert_eq!(fake.search_queries(), ["Alpha S01E04"]);
    grabbed(
        &mut h,
        [
            crate::library::release_coverage("Alpha S01E04").unwrap(),
            crate::library::release_coverage("Bravo S01E04").unwrap(),
        ],
    );
    fake.wait_searches(2).await;
    fake.search_permits.add_permits(8);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(fake.search_queries(), ["Alpha S01E04", "Alpha S01E05"]);
    let outcome = dialog(&h).library.rows[0].outcome.as_ref().unwrap();
    assert_eq!(outcome.request.query, "Alpha S01E05");
    assert!(outcome.is_empty(), "the obsolete episode must not land");
    assert!(h.effects.is_empty(), "batch searches never auto-open");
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
    assert!(h.text().contains("Ctrl+G/Esc cancel"));
    h.press(&[key(KeyCode::Esc)]);
    assert!(h.text().contains("Schedule check cancelled"));
    fake.tvmaze_permits.add_permits(64);
    h.settle().await;
    assert!(!h.text().contains("S01E04"));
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
    let current = dialog(&h).check.id().expect("a running check");
    h.press(&[key(KeyCode::Esc)]);
    assert!(h.workflows.apply(panicked(current)).is_empty(), "cancelled");
    h.press(&[ch('r')]);
    let replacement = dialog(&h).check.id().expect("a running check");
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

// The other section orders by typed standing, never by the note text.
#[test]
fn other_section_orders_by_standing_not_note_text() {
    let root = tempfile::tempdir().expect("library root");
    for name in ["Aired", "Broken", "Broken.", "Caught", "Ended", "Fresh"] {
        let show = root.path().join(name);
        std::fs::create_dir_all(&show).expect("series folder");
        std::fs::write(show.join(format!("{name}.S01E01.mkv")), "").expect("episode file");
    }
    let schedule = |name: &str, status: &str| {
        let day = time::macros::date!(2026 - 10 - 01);
        ShowSchedule::new(
            name,
            [(Episode::new(1, 1), day)].into_iter().collect(),
            Some(status.to_owned()),
            Default::default(),
        )
    };
    let mut lib = UpNextLibrary::new(rescan(&root), today(), None).expect("tv rows");
    let index = |lib: &UpNextLibrary, name: &str| {
        lib.rows
            .iter()
            .position(|r| r.name.eq_ignore_ascii_case(name))
            .expect("row")
    };
    lib.record_schedule(index(&lib, "Caught"), Some(schedule("Caught", "Running")));
    lib.record_schedule(index(&lib, "Ended"), Some(schedule("Ended", "Ended")));
    lib.record_schedule(index(&lib, "Aired"), None);
    // Notes that mimic other standings change nothing.
    let aired = index(&lib, "Aired");
    lib.rows[aired].note = "caught up".into();
    let caught = index(&lib, "Caught");
    lib.rows[caught].note = "HTTP 500".into();
    // As while an `R` refresh is pending.
    let ended = index(&lib, "Ended");
    lib.rows[ended].lookup_complete = false;
    lib.rows[ended].note = "not checked".into();
    let order: Vec<_> = lib
        .display_items()
        .into_iter()
        .filter_map(|item| match item {
            DisplayItem::Show(i) => Some(lib.rows[i].name.to_lowercase()),
            DisplayItem::Heading { .. } => None,
        })
        .collect();
    assert_eq!(order, ["fresh", "caught", "ended", "aired", "broken"]);
    assert!(!lib.checkable(&lib.rows[index(&lib, "Broken")]));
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
    let items = dialog(&h).library.display_items().len();
    assert_eq!(items, dialog(&h).library.rows.len() + 1);
    assert_eq!(dialog(&h).highlighted(), 0);
    h.press(&[key(KeyCode::Up)]);
    assert_eq!(dialog(&h).highlighted(), items - 1);
    h.press(&[key(KeyCode::Down)]);
    assert_eq!(dialog(&h).highlighted(), 0);
    h.press(&[key(KeyCode::PageUp)]);
    assert_eq!(dialog(&h).highlighted(), 0, "pages do not wrap");
    // Section header is present and toggleable even with zero actionable rows.
    h.press(&[ch('z')]);
    assert_eq!(dialog(&h).library.display_items().len(), 1);
    h.press(&[key(KeyCode::Enter)]);
    assert_eq!(dialog(&h).library.display_items().len(), items);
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
    assert!(
        h.text().contains("READY Huge · S01E9999999999"),
        "{}",
        h.text()
    );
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

// Compact footer-styled hints fit on one line at 80×24, giving the list
// 16 rows of 71 cells (one heading then 3 rows per show), so pages land
// on 6, 11, then 5.
// A resize keeps the highlighted show in view even if its height changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn up_next_pages_by_rendered_rows_and_keeps_selection_visible_on_resize() {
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
    assert_eq!(trail, [(6, 3), (11, 18), (5, 13)]);
    h.press(&[key(KeyCode::Esc)]);

    let mut h = Harness::new(&fake, true, 100, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[key(KeyCode::End)]);
    // Unchecked names no longer repeat a status, so they fit one per row.
    assert_eq!(view(&mut h), (30, 15));
    h.cx = crate::tui::dialogs::ModalCx {
        width: 80,
        height: 24,
    };
    assert!(h.text().contains("Q29"), "the highlight stays in view");
    assert_eq!(dialog(&h).highlighted(), 30);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multi_episode_ready_shows_all_aired_and_uses_season_pack_fallback() {
    let fake = Fake::start().await;
    let root = tempfile::tempdir().expect("library root");
    for (show, owned) in [("Duo", 7u32), ("Trio", 7u32)] {
        let dir = root.path().join(show);
        std::fs::create_dir_all(&dir).expect("series folder");
        std::fs::write(dir.join(format!("{show}.S04E{owned:02}.mkv")), "").expect("ep");
    }
    {
        let mut state = fake.state();
        state.tvmaze_catalog.push(json!({
            "name": "Duo", "id": 1, "status": "Running", "_embedded": {"episodes": [
                {"season": 4, "number": 7, "airdate": "2026-10-01"},
                {"season": 4, "number": 8, "airdate": "2026-10-08"},
                {"season": 4, "number": 9, "airdate": "2026-10-15"},
            ]}
        }));
        state.tvmaze_catalog.push(json!({
            "name": "Trio", "id": 2, "status": "Running", "_embedded": {"episodes": [
                {"season": 4, "number": 7, "airdate": "2026-10-01"},
                {"season": 4, "number": 8, "airdate": "2026-10-08"},
                {"season": 4, "number": 9, "airdate": "2026-10-15"},
                {"season": 4, "number": 10, "airdate": "2026-10-22"},
            ]}
        }));
        state.search_payloads.insert(
            1,
            vec![
                json!({"title": "Duo S04E08 1080p ENG", "indexer": "Fixture One", "protocol": "torrent",
                    "guid": "duo8", "infoHash": "d8", "indexerId": 1, "seeders": 20, "size": 1_000_000_000u64}),
                json!({"title": "Trio S04 Complete 1080p WEB-DL", "indexer": "Fixture One", "protocol": "torrent",
                    "guid": "trio-pack", "infoHash": "tp", "indexerId": 1, "seeders": 40, "size": 8_000_000_000u64}),
                json!({"title": "Trio S04E08 1080p WEB-DL", "indexer": "Fixture One", "protocol": "torrent",
                    "guid": "trio8", "infoHash": "t8", "indexerId": 1, "seeders": 15, "size": 1_000_000_000u64}),
            ],
        );
    }
    let library = rescan(&root);
    let mut h = Harness::new(&fake, true, 120, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    let screen = h.text();
    assert!(screen.contains("S04E08–E09 (2 aired)"), "{screen}");
    assert!(screen.contains("S04E08–E10 (3 aired)"), "{screen}");
    let column = |name: &str| {
        screen
            .lines()
            .find(|line| line.contains(name))
            .unwrap()
            .find("S04")
    };
    assert_eq!(column("READY Duo"), column("READY Trio"));

    // Details for Trio note the season-pack fallback.
    h.press(&[key(KeyCode::Down), ch('i')]);
    assert!(
        h.text().contains("searches season for packs"),
        "{}",
        h.text()
    );
    h.press(&[key(KeyCode::Esc)]);

    // `a` searches exact episode for 2-aired Duo and season query for 3-aired Trio.
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(fake.search_queries(), ["Duo S04E08", "Trio S04"]);
    let searched = h.text();
    assert!(searched.contains("1 exact listings"), "{searched}");
    assert!(searched.contains("listings (season)"), "{searched}");

    // Opening Trio keeps the season pack (not stripped by an exact-episode target).
    h.press(&[key(KeyCode::Enter)]);
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("{:?}", h.effects)
    };
    let titles: Vec<_> = outcome.releases().map(|r| r.title.as_str()).collect();
    assert!(
        titles.contains(&"Trio S04 Complete 1080p WEB-DL"),
        "{titles:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disk_cache_hydrates_new_session_and_shift_r_forces_refresh() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let cache_dir = tempfile::tempdir().expect("cache dir");
    let cache_path = cache_dir.path().join("tvmaze-cache.json");

    let mut first = Harness::with_cache(&fake, true, Some(cache_path.clone()), 100, 30);
    first
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    first.press(&[ch('r')]);
    first.until(|h| !dialog(h).busy()).await;
    let requests_after_first = tvmaze_requests(&fake);
    assert!(requests_after_first > 0);
    assert!(cache_path.exists());

    // A brand-new Workflows session hydrates directly from disk with zero TVmaze requests.
    let mut second = Harness::with_cache(&fake, true, Some(cache_path.clone()), 100, 30);
    second
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    assert!(
        !second.text().contains("READY Alpha"),
        "cache work must be delivered through the mailbox"
    );
    second.step().await;
    let hydrated = second.text();
    assert!(
        hydrated.contains("Loaded") && hydrated.contains("READY Alpha"),
        "{hydrated}"
    );
    assert_eq!(tvmaze_requests(&fake), requests_after_first);

    assert_eq!(dialog(&second).highlighted_row().unwrap().name, "Alpha");

    // A quick `r` must still skip fresh hits, including no-unique-match
    // answers. Preserve a selection made while the disk worker was running.
    let mut quick = Harness::with_cache(&fake, true, Some(cache_path), 100, 30);
    quick
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    quick.press(&[key(KeyCode::Down), key(KeyCode::Down), ch('r')]);
    quick.step().await;
    assert!(!dialog(&quick).busy());
    assert_eq!(dialog(&quick).highlighted_row().unwrap().name, "Bravo");
    assert_eq!(tvmaze_requests(&fake), requests_after_first);

    // Shift+R forces a live refresh from TVmaze.
    second.press(&[ch('R')]);
    second.until(|h| !checking(h)).await;
    assert!(tvmaze_requests(&fake) > requests_after_first);
}

#[tokio::test]
async fn grabs_while_loading_apply_to_fresh_cache_hits_before_search() {
    let fake = Fake::start().await;
    let (root, library) = catalog(&fake);
    let path = root.path().join("cache.json");
    let mut first = Harness::with_cache(&fake, true, Some(path.clone()), 100, 30);
    first
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    first.press(&[ch('r')]);
    first.until(|h| !dialog(h).busy()).await;
    let requests = tvmaze_requests(&fake);

    let mut h = Harness::with_cache(&fake, true, Some(path), 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    // Finish the grabs before delivering the worker's cached rows. Both the
    // exact range and the pack cover E04, but not the future E05.
    grabbed(
        &mut h,
        [
            crate::library::release_coverage("Alpha S01E02-E04").unwrap(),
            crate::library::release_coverage("Bravo S01 Complete").unwrap(),
        ],
    );
    h.step().await;
    assert!(!dialog(&h).busy());
    assert_eq!(tvmaze_requests(&fake), requests);
    let loaded = h.text();
    assert!(
        loaded.contains("✓ Alpha")
            && loaded.contains("✓ Bravo")
            && loaded.matches("submitted S01E04").count() == 2,
        "{loaded}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(0)
    );
    h.press(&[ch('a')]);
    assert!(!dialog(&h).busy());
    assert!(fake.search_queries().is_empty());
}

#[tokio::test]
async fn closing_or_cancelling_while_hydrating_cannot_trigger_a_late_check() {
    let fake = Fake::start().await;
    let (root, library) = catalog(&fake);
    let mut h = Harness::with_cache(&fake, true, Some(root.path().join("absent.json")), 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    let stale = tokio::time::timeout(Duration::from_secs(5), h.messages.recv())
        .await
        .unwrap()
        .unwrap();
    h.press(&[key(KeyCode::Esc)]);
    assert!(!h.workflows.is_open());
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('R')]);
    h.workflows.apply(stale);
    assert!(matches!(
        dialog(&h).check,
        CheckState::CheckAfterLoad { force: true }
    ));
    h.press(&[key(KeyCode::Esc)]);
    h.step().await;
    assert!(!dialog(&h).busy());
    assert!(!dialog(&h).check.loading());
    assert!(h.text().contains("Schedule check cancelled"));
    assert_eq!(tvmaze_requests(&fake), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hint_bar_uses_bold_keys_and_readable_labels_like_main_footer() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 24);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    let buf = h.buffer();
    let mut found_bold_r = false;
    let mut found_readable_label = false;
    for y in 0..buf.area.height {
        let cells: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        let needle = [
            "r", " ", "c", "h", "e", "c", "k", " ", "d", "a", "t", "e", "s",
        ];
        if let Some(pos) = cells.windows(needle.len()).position(|w| w == needle) {
            let key_cell = &buf[(pos as u16, y)];
            let label_cell = &buf[((pos + 2) as u16, y)];
            found_bold_r = key_cell.modifier.contains(Modifier::BOLD);
            found_readable_label = label_cell.fg != Color::DarkGray;
            break;
        }
    }
    assert!(found_bold_r, "hint key should be bold");
    assert!(found_readable_label, "hint label should not be dimmed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grabbed_show_survives_unchanged_refresh_and_skips_ready_queue() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;

    // Enter on Alpha searches and auto-opens results; mark Alpha grabbed and reopen.
    h.press(&[key(KeyCode::Enter)]);
    h.until(|h| !h.workflows.is_open()).await;
    assert!(matches!(
        h.effects.last(),
        Some(Effect::OpenEpisodeResults(_))
    ));
    grabbed(
        &mut h,
        [crate::library::release_coverage("Alpha S01E04 1080p").expect("alpha coverage")],
    );
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    assert!(h.text().contains("✓ Alpha") && h.text().contains("grabbed"));

    // Shift+R with unchanged TVmaze catalog keeps Alpha grabbed, excludes it
    // from ready_count, and `a` queues only Bravo (not Alpha).
    h.press(&[ch('R')]);
    h.until(|h| !checking(h)).await;
    let after_refresh = h.text();
    assert!(
        after_refresh.contains("✓ Alpha")
            && after_refresh.contains("grabbed")
            && !after_refresh.contains("READY Alpha"),
        "{after_refresh}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(1)
    );
    let before_queue = fake.search_queries().len();
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(&fake.search_queries()[before_queue..], ["Bravo S01E04"]);

    // Marking an unsearched show grabbed (e.g. grabbed from ordinary results)
    // also keeps rendering, counting, and `a` in agreement.
    let mut second = Harness::new(&fake, true, 100, 30);
    second
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    second.press(&[ch('r')]);
    second.until(|h| !checking(h)).await;
    grabbed(
        &mut second,
        [crate::library::release_coverage("Alpha S01E04 1080p").expect("alpha coverage")],
    );
    grabbed(
        &mut second,
        [crate::library::release_coverage("Bravo S01E04 1080p").expect("bravo coverage")],
    );
    let both = second.text();
    assert!(
        both.contains("✓ Alpha") && both.contains("✓ Bravo"),
        "{both}"
    );
    assert_eq!(
        second
            .workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(0)
    );
    let before_second_a = fake.search_queries().len();
    second.press(&[ch('a')]);
    second.settle().await;
    assert_eq!(fake.search_queries().len(), before_second_a);
}

#[tokio::test]
async fn packs_submitted_after_midnight_use_the_claim_day_for_open_and_cached_rows() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    for show in &mut fake.state().tvmaze_catalog[..2] {
        show["_embedded"]["episodes"][4]["airdate"] = json!("2026-11-02");
    }
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("upcoming S01E05 2026-11-02"));

    // Both POSTs happen the next day, while the rows still describe Nov 1.
    let next_day = time::macros::date!(2026 - 11 - 02);
    let pack = |title| (crate::library::release_coverage(title).unwrap(), next_day);
    h.workflows
        .mark_up_next_grabbed(vec![pack("Alpha S01 Complete")]);
    h.press(&[key(KeyCode::Esc)]);
    h.workflows
        .mark_up_next_grabbed(vec![pack("Bravo S01 Complete")]);

    h.workflows
        .open_up_next(Some(&library), false, next_day, None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    let checked = h.text();
    assert_eq!(
        checked.matches("submitted S01E04–E05").count(),
        2,
        "{checked}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), next_day, None),
        Some(0)
    );
    h.press(&[ch('a')]);
    assert!(!dialog(&h).busy());
}

#[tokio::test]
async fn session_submissions_survive_failed_refresh_and_rescan_without_claiming_future_episodes() {
    let fake = Fake::start().await;
    let (root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    // The check has started but no schedule reply has landed yet.
    grabbed(
        &mut h,
        [crate::library::release_coverage("Alpha S01E04").unwrap()],
    );
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("✓ Alpha"));
    grabbed(
        &mut h,
        [crate::library::release_coverage("Bravo S01 Complete").unwrap()],
    );
    assert!(h.text().contains("✓ Bravo"));

    fake.state().tvmaze_status = 500;
    h.press(&[ch('R')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("HTTP 500"));
    fake.state().tvmaze_status = 200;
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("✓ Alpha"));

    h.press(&[key(KeyCode::Esc)]);
    fake.state().tvmaze_catalog[1]["_embedded"]["episodes"][4]["airdate"] = json!("2026-10-30");
    let rescanned = rescan(&root);
    h.workflows
        .open_up_next(Some(&rescanned), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(fake.search_queries(), ["Bravo S01E05"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_refresh_clears_stale_search_outcome() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    h.press(&[key(KeyCode::Enter)]);
    h.until(|h| !h.workflows.is_open()).await;
    assert!(matches!(
        h.effects.last(),
        Some(Effect::OpenEpisodeResults(_))
    ));
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    assert!(h.text().contains("SEARCHED Alpha"));

    // Shift+R with TVmaze HTTP 500 invalidates dependent search state so Alpha
    // neither renders as SEARCHED nor opens stale cached results on Enter.
    fake.state().tvmaze_status = 500;
    h.press(&[ch('R')]);
    h.until(|h| !checking(h)).await;
    let after_err = h.text();
    assert!(!after_err.contains("SEARCHED Alpha"), "{after_err}");
    assert!(after_err.contains("HTTP 500"), "{after_err}");
    assert!(
        after_err.contains("6 failed") && !after_err.contains("pending"),
        "{after_err}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(0)
    );
    // Navigate to Alpha (row 1 after section header) and press Enter: must not open stale results.
    h.effects.clear();
    h.press(&[key(KeyCode::Down), key(KeyCode::Enter)]);
    assert!(h.effects.is_empty(), "{:?}", h.effects);
}

#[test]
fn header_renders_zero_ready_only_when_checked() {
    let unchecked =
        crate::tui::lines::header_line(80, false, None, None, Some(2), None, false, None, None);
    let zero =
        crate::tui::lines::header_line(80, false, None, None, Some(2), None, false, None, Some(0));
    let ready =
        crate::tui::lines::header_line(80, false, None, None, Some(2), None, false, None, Some(2));
    assert!(!unchecked.to_string().contains("Up Next:"));
    assert!(zero.to_string().contains("Up Next: 0 ready"), "{zero}");
    assert!(ready.to_string().contains("Up Next: 2 ready"), "{ready}");
    let zero_span = zero
        .spans
        .iter()
        .find(|s| s.content.contains("Up Next: 0 ready"))
        .expect("zero ready span");
    assert_eq!(zero_span.style.fg, Some(Color::DarkGray));
    let ready_span = ready
        .spans
        .iter()
        .find(|s| s.content.contains("Up Next: 2 ready"))
        .expect("ready span");
    assert_eq!(ready_span.style.fg, Some(Color::Green));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn caught_up_ordinary_grab_does_not_suppress_newly_aired_episode() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;

    // Upcoming is checked and caught up (owns S01E01..E04, S01E05 is future).
    // Grabbing an older Upcoming episode from ordinary results must not mark it
    // grabbed or suppress a newly aired episode discovered on Shift+R.
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(2)
    );
    grabbed(
        &mut h,
        [crate::library::release_coverage("Upcoming S01E02 1080p").expect("upcoming coverage")],
    );

    // Now S01E05 airs and Shift+R refreshes TVmaze.
    {
        let mut state = fake.state();
        let upcoming = state
            .tvmaze_catalog
            .iter_mut()
            .find(|s| s["name"] == "Upcoming")
            .expect("Upcoming in catalog");
        upcoming["_embedded"]["episodes"] = json!([
            {"season": 1, "number": 4, "airdate": "2026-10-10"},
            {"season": 1, "number": 5, "airdate": "2026-10-20"},
        ]);
    }
    h.press(&[ch('R')]);
    h.until(|h| !checking(h)).await;

    let refreshed = h.text();
    assert!(
        refreshed.contains("READY Upcoming") && !refreshed.contains("✓ Upcoming"),
        "{refreshed}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(3)
    );
    // Pressing `a` queues Upcoming along with Alpha and Bravo.
    let before = fake.search_queries().len();
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(
        &fake.search_queries()[before..],
        ["Alpha S01E04", "Bravo S01E04", "Upcoming S01E05"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enter_shows_inline_searching_auto_opens_and_stays_on_empty_or_details() {
    let fake = Fake::start().await;
    let (_root, library) = catalog(&fake);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;
    assert!(h.text().contains("Enter search"));

    // Hold search so we can verify the inline SEARCHING row indicator.
    fake.hold_searches();
    h.press(&[key(KeyCode::Enter)]);
    h.settle().await;
    let searching_screen = h.text();
    assert!(
        searching_screen.contains("SEARCHING Alpha"),
        "{searching_screen}"
    );
    assert!(!searching_screen.contains("0 queued"), "{searching_screen}");
    assert!(searching_screen.contains("Ctrl+G/Esc cancel"));
    for invalid in [
        "search all ready",
        "Enter search",
        "Enter open",
        "R refresh",
        "r check dates",
    ] {
        assert!(!searching_screen.contains(invalid), "{searching_screen}");
    }

    // Releasing the search auto-opens Alpha's results in one Enter press.
    fake.search_permits.add_permits(64);
    h.until(|h| !h.workflows.is_open()).await;
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("expected auto-open, got {:?}", h.effects);
    };
    assert_eq!(
        outcome.releases().next().map(|r| r.title.as_str()),
        Some("Alpha S01E04 1080p ENG")
    );

    // Reopen without grabbing: Alpha stays highlighted (SEARCHED) and Enter reopens immediately.
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    assert!(h.text().contains("SEARCHED Alpha"));
    assert_eq!(dialog(&h).highlighted(), 1); // READY Bravo at 0, SEARCHED Alpha at 1

    // Move to Bravo with `k`, make Prowlarr return 0 listings: Enter stays in Up Next.
    fake.state().search_payloads.insert(1, Vec::new());
    h.press(&[ch('k'), key(KeyCode::Enter)]);
    h.until(|h| !dialog(h).busy()).await;
    assert!(h.workflows.is_open(), "0 listings should stay in Up Next");
    assert!(h.text().contains("0 exact listings"), "{}", h.text());
    assert!(
        h.text().contains("0 listings") && h.text().contains("Enter open results"),
        "{}",
        h.text()
    );
    // Second Enter still opens the empty results if the user wants to inspect them.
    h.press(&[key(KeyCode::Enter)]);
    assert!(!h.workflows.is_open());
    assert!(matches!(
        h.effects.last(),
        Some(Effect::OpenEpisodeResults(out)) if out.is_empty()
    ));

    // All indexers fail on a single Enter search: stay open, show the error, and allow retry.
    let mut failing = Harness::new(&fake, true, 100, 30);
    fake.state().failing_indexers.extend([1, 2]);
    failing
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    failing.press(&[ch('r')]);
    failing.until(|h| !checking(h)).await;
    failing.press(&[key(KeyCode::Enter)]);
    failing.until(|h| !dialog(h).busy()).await;
    assert!(
        failing.workflows.is_open(),
        "failed search should keep Up Next open"
    );
    let err_screen = failing.text();
    assert!(
        err_screen.contains("HTTP 500") && !err_screen.contains("Search complete"),
        "{err_screen}"
    );
    // Once indexers recover, pressing Enter retries and auto-opens Alpha.
    fake.state().failing_indexers.clear();
    fake.state().search_payloads.insert(
        1,
        vec![json!({"indexerId": 1, "protocol": "torrent", "title": "Alpha S01E04 1080p ENG", "guid": "a", "seeders": 20})],
    );
    failing.press(&[key(KeyCode::Enter)]);
    failing.until(|h| !h.workflows.is_open()).await;
    assert!(matches!(
        failing.effects.last(),
        Some(Effect::OpenEpisodeResults(out))
            if out.releases().next().map(|r| r.title.as_str()) == Some("Alpha S01E04 1080p ENG")
    ));

    // Collapsing Other with `z` while a grabbed row is highlighted keeps the
    // grabbed row selected so Enter opens its cached results instead of toggling Other.
    grabbed(
        &mut failing,
        [crate::library::release_coverage("Alpha S01E04 1080p").expect("alpha coverage")],
    );
    failing
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    failing.press(&[ch('z'), ch('j')]); // expand Other, move from READY Bravo (0) to ✓ Alpha (1)
    assert_eq!(dialog(&failing).highlighted(), 1);
    failing.press(&[ch('z')]); // collapse Other while ✓ Alpha is highlighted
    assert_eq!(dialog(&failing).highlighted(), 1);
    failing.press(&[key(KeyCode::Enter)]);
    assert!(
        !failing.workflows.is_open(),
        "Enter on grabbed row after collapsing Other should open cached results"
    );
    assert!(matches!(
        failing.effects.last(),
        Some(Effect::OpenEpisodeResults(out))
            if out.releases().next().map(|r| r.title.as_str()) == Some("Alpha S01E04 1080p ENG")
    ));

    // If ScheduleDetails is open on top when a single search lands, don't hijack it.
    let mut second = Harness::new(&fake, true, 100, 30);
    fake.state().search_payloads.insert(
        1,
        vec![json!({"indexerId": 1, "protocol": "torrent", "title": "Alpha S01E04 1080p ENG", "guid": "a", "seeders": 20})],
    );
    second
        .workflows
        .open_up_next(Some(&library), false, today(), None);
    second.press(&[ch('r')]);
    second.until(|h| !checking(h)).await;
    fake.hold_searches();
    second.press(&[key(KeyCode::Enter), ch('i')]);
    assert!(matches!(
        second.workflows.modals().top(),
        Some(Modal::ScheduleDetails(_))
    ));
    fake.search_permits.add_permits(64);
    second.until(|h| !dialog(h).busy()).await;
    assert!(matches!(
        second.workflows.modals().top(),
        Some(Modal::ScheduleDetails(_))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vim_keys_navigate_up_next_and_details_and_reopen_advances_past_grabbed() {
    let fake = Fake::start().await;
    let root = tempfile::tempdir().expect("library root");
    {
        let mut s = fake.state();
        for (id, name) in [(1, "Alpha"), (2, "Bravo"), (3, "Charlie")] {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name} S01E01.mkv")), "").unwrap();
            s.tvmaze_catalog.push(json!({
                "id": id,
                "name": name,
                "status": "Running",
                "_embedded": {
                    "episodes": [
                        {"season": 1, "number": 1, "airdate": "2026-10-01"},
                        {"season": 1, "number": 2, "airdate": "2026-10-05"},
                        {"season": 1, "number": 3, "airdate": "2026-12-15"},
                        {"season": 1, "number": 4, "airdate": "2026-12-22"},
                        {"season": 1, "number": 5, "airdate": "2026-12-29"},
                        {"season": 1, "number": 6, "airdate": "2027-01-05"},
                        {"season": 1, "number": 7, "airdate": "2027-01-12"},
                        {"season": 1, "number": 8, "airdate": "2027-01-19"},
                        {"season": 1, "number": 9, "airdate": "2027-01-26"},
                    ]
                }
            }));
        }
        s.search_payloads.insert(
            1,
            vec![
                json!({"indexerId": 1, "protocol": "torrent", "title": "Bravo S01E02 1080p ENG", "guid": "b", "seeders": 20}),
                json!({"indexerId": 1, "protocol": "torrent", "title": "Charlie S01E02 1080p ENG", "guid": "c", "seeders": 20}),
            ],
        );
    }
    let library = rescan(&root);
    let mut h = Harness::new(&fake, true, 80, 12);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;

    // `j`, `k`, `G`, `g` navigate Up Next rows.
    assert_eq!(dialog(&h).highlighted(), 0); // Alpha
    h.press(&[ch('j')]);
    assert_eq!(dialog(&h).highlighted(), 1); // Bravo
    h.press(&[ch('G')]);
    assert_eq!(dialog(&h).highlighted(), 2); // Charlie
    h.press(&[ch('g')]);
    assert_eq!(dialog(&h).highlighted(), 0); // Alpha
    h.press(&[ch('j')]);
    assert_eq!(dialog(&h).highlighted(), 1); // Bravo

    // `i` opens ScheduleDetails where `j`/`k`/`G`/`g` scroll the body.
    h.press(&[ch('i')]);
    let before_scroll = h.text();
    h.press(&[ch('G')]);
    let after_scroll = h.text();
    assert_ne!(
        before_scroll, after_scroll,
        "G should scroll ScheduleDetails"
    );
    h.press(&[ch('g')]);
    assert_eq!(h.text(), before_scroll, "g should scroll back to top");
    h.press(&[key(KeyCode::Esc)]);

    // Open Bravo (row 1), mark it grabbed, reopen: cursor advances to Charlie (new row 1),
    // not Alpha (0) and not grabbed Bravo (2).
    h.press(&[key(KeyCode::Enter)]);
    h.until(|h| !h.workflows.is_open()).await;
    grabbed(
        &mut h,
        [crate::library::release_coverage("Bravo S01E02 1080p").expect("bravo coverage")],
    );
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    assert_eq!(dialog(&h).highlighted(), 1); // Alpha at 0, Charlie at 1, ✓ Bravo at 2
    h.press(&[key(KeyCode::Enter)]);
    h.until(|h| !h.workflows.is_open()).await;
    let Some(Effect::OpenEpisodeResults(outcome)) = h.effects.last() else {
        panic!("expected Charlie auto-open, got {:?}", h.effects);
    };
    assert_eq!(
        outcome.releases().next().map(|r| r.title.as_str()),
        Some("Charlie S01E02 1080p ENG")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_episode_and_season_pack_grabs_keep_outstanding_ready_actionable() {
    let fake = Fake::start().await;
    let root = tempfile::tempdir().expect("library root");
    {
        let mut s = fake.state();
        let dir = root.path().join("Alpha");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Alpha S01E01.mkv"), "").unwrap();
        s.tvmaze_catalog.push(json!({
            "id": 1,
            "name": "Alpha",
            "status": "Running",
            "_embedded": {
                "episodes": [
                    {"season": 1, "number": 1, "airdate": "2026-10-01"},
                    {"season": 1, "number": 2, "airdate": "2026-10-08"},
                    {"season": 1, "number": 3, "airdate": "2026-10-15"},
                    {"season": 1, "number": 4, "airdate": "2026-10-22"},
                    {"season": 2, "number": 1, "airdate": "2026-11-01"},
                ]
            }
        }));
    }
    let library = rescan(&root);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;

    // Unrelated, wrong-episode, wrong-season, and ambiguous titles never suppress READY Alpha.
    for ignored in [
        "Bravo S01E02 1080p ENG",
        "Alpha S01E99 1080p ENG",
        "Alpha S03 Complete 1080p WEB-DL",
    ] {
        let cov = crate::library::release_coverage(ignored).expect("valid release grammar");
        grabbed(&mut h, [cov]);
    }
    assert!(crate::library::release_coverage("Alpha S01 Part 1 1080p").is_none());
    assert!(crate::library::release_coverage("Alpha Complete Series 1080p").is_none());
    assert!(crate::library::release_coverage("Alpha S01E02a 1080p").is_none());
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(1)
    );
    assert!(h.text().contains("READY Alpha"), "{}", h.text());

    // Sparse run Alpha S01E02E04 must leave S01E03 (and S02E01) actionable; reversed S01E04-E02 leaves E02..E03.
    let sparse =
        crate::library::release_coverage("Alpha S01E02E04 1080p ENG").expect("sparse coverage");
    assert!(!sparse.covers(&crate::airdates::Episode::new(1, 3)));
    let reversed =
        crate::library::release_coverage("Alpha S01E04-E02 1080p ENG").expect("reversed coverage");
    assert!(!reversed.covers(&crate::airdates::Episode::new(1, 2)));
    assert!(!reversed.covers(&crate::airdates::Episode::new(1, 3)));

    // Multi-episode grab while dialog is open marks S01E02-E03 submitted, leaving S01E04 + S02E01 ready.
    let multi =
        crate::library::release_coverage("Alpha S01E02-E03 1080p ENG").expect("multi-episode");
    grabbed(&mut h, [multi]);
    let after_multi = h.text();
    assert!(
        after_multi.contains("READY Alpha")
            && after_multi.contains("S01E04, S02E01 (2 aired)")
            && after_multi.contains("submitted S01E02–E03"),
        "{after_multi}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(1)
    );

    // Schedule details distinguish owned-since-ready from session-submitted episodes.
    h.press(&[ch('i')]);
    let details = h.text();
    assert!(
        details.contains("Ready (aired since last owned)")
            && details.contains("S01E04, S02E01")
            && details.contains("Submitted (this session)")
            && details.contains("S01E02–E03"),
        "{details}"
    );
    h.press(&[key(KeyCode::Esc)]);

    // Unchanged Shift+R refresh preserves submitted episodes and outstanding ready state.
    h.press(&[ch('R')]);
    h.until(|h| !checking(h)).await;
    let after_refresh = h.text();
    assert!(
        after_refresh.contains("READY Alpha") && after_refresh.contains("submitted S01E02–E03"),
        "{after_refresh}"
    );

    // `a` searches the next outstanding episode (S01E04), not already-submitted S01E02.
    let before = fake.search_queries().len();
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(&fake.search_queries()[before..], ["Alpha S01E04"]);

    // Season 1 pack marks S01E04 submitted, leaving S02E01 outstanding and actionable.
    let s1_pack =
        crate::library::release_coverage("Alpha S01 Complete 1080p WEB-DL").expect("S01 pack");
    grabbed(&mut h, [s1_pack]);
    let after_s1 = h.text();
    assert!(
        after_s1.contains("READY Alpha")
            && after_s1.contains("· S02E01")
            && after_s1.contains("submitted S01E02–E04"),
        "{after_s1}"
    );
    let before_s2 = fake.search_queries().len();
    h.press(&[ch('a')]);
    h.until(|h| !dialog(h).busy()).await;
    assert_eq!(&fake.search_queries()[before_s2..], ["Alpha S02E01"]);

    // Season 2 pack covers the final outstanding episode -> ✓ Alpha · grabbed, 0 ready,
    // idle dialog status updates to `0 ready`, and completed row/details no longer say READY.
    let s2_pack =
        crate::library::release_coverage("Alpha S02 Complete 1080p WEB-DL").expect("S02 pack");
    grabbed(&mut h, [s2_pack]);
    let done = h.text();
    assert!(
        done.contains("✓ Alpha")
            && done.contains("grabbed")
            && done.contains("0 ready")
            && !done.contains("READY Alpha"),
        "{done}"
    );
    h.press(&[ch('i')]);
    let done_details = h.text();
    assert!(
        !done_details.contains("Ready (aired") && done_details.contains("Submitted (this session)"),
        "{done_details}"
    );
    h.press(&[key(KeyCode::Esc)]);

    // Unchanged Shift+R refresh on a completed row also keeps `submitted`, not `ready`.
    h.press(&[ch('R')]);
    h.until(|h| !checking(h)).await;
    let refreshed_done = h.text();
    assert!(
        refreshed_done.contains("✓ Alpha")
            && refreshed_done.contains("grabbed")
            && !refreshed_done.contains("READY Alpha"),
        "{refreshed_done}"
    );
    assert_eq!(
        h.workflows
            .up_next_ready_count(Some(&library), today(), None),
        Some(0)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_single_grabs_covering_all_ready_episodes_retains_cached_season_outcome() {
    let fake = Fake::start().await;
    let root = tempfile::tempdir().expect("library root");
    {
        let mut s = fake.state();
        let dir = root.path().join("Alpha");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Alpha S01E01.mkv"), "").unwrap();
        s.tvmaze_catalog.push(json!({
            "id": 1,
            "name": "Alpha",
            "status": "Running",
            "_embedded": {
                "episodes": [
                    {"season": 1, "number": 1, "airdate": "2026-10-01"},
                    {"season": 1, "number": 2, "airdate": "2026-10-08"},
                    {"season": 1, "number": 3, "airdate": "2026-10-15"},
                    {"season": 1, "number": 4, "airdate": "2026-10-22"},
                ]
            }
        }));
        s.search_payloads.insert(
            1,
            vec![json!({"indexerId": 1, "protocol": "torrent", "title": "Alpha S01 Complete 1080p", "guid": "s1", "seeders": 20})],
        );
    }
    let library = rescan(&root);
    let mut h = Harness::new(&fake, true, 100, 30);
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    h.press(&[ch('r')]);
    h.until(|h| !checking(h)).await;

    // Enter searches season fallback (Alpha S01) and caches the season outcome.
    h.press(&[key(KeyCode::Enter)]);
    h.until(|h| !h.workflows.is_open()).await;
    assert!(matches!(
        h.effects.last(),
        Some(Effect::OpenEpisodeResults(_))
    ));

    // Three single-episode grabs in one batch covering E02-E04 collectively mark Alpha
    // grabbed while retaining the cached season outcome for Enter.
    let batch_coverages = [
        crate::library::release_coverage("Alpha S01E02 1080p").unwrap(),
        crate::library::release_coverage("Alpha S01E03 1080p").unwrap(),
        crate::library::release_coverage("Alpha S01E04 1080p").unwrap(),
    ];
    grabbed(&mut h, batch_coverages);
    let before = fake.search_queries().len();
    h.workflows
        .open_up_next(Some(&library), false, today(), None);
    assert!(h.text().contains("✓ Alpha") && h.text().contains("grabbed"));
    h.press(&[key(KeyCode::Enter)]);
    assert!(!h.workflows.is_open());
    assert!(matches!(
        h.effects.last(),
        Some(Effect::OpenEpisodeResults(_))
    ));
    assert_eq!(
        fake.search_queries().len(),
        before,
        "Enter on ✓ Alpha should reuse cached season outcome without searching again"
    );
}
