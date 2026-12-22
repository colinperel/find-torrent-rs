use super::*;
use crossterm::event::KeyCode::Down;
use std::{fs, path::Path};
use tempfile::TempDir;
use trova::airdates::local_today;
use tui_harness::fixtures::{make_library, visionquest_releases, visionquest_show};

fn episodes(root: &Path, name: &str, owned: &[&str]) {
    let folder = root.join("TV Shows").join(name);
    fs::create_dir_all(&folder).unwrap();
    for label in owned {
        fs::write(folder.join(format!("{name} {label}.mkv")), []).unwrap();
    }
}

fn assert_tvmaze_has_no_key(fake: &FakeProwlarr, expected_calls: usize) {
    let state = fake.lock();
    let calls: Vec<_> = state
        .requests
        .iter()
        .filter(|r| r.path.starts_with("/tvmaze/"))
        .collect();
    assert_eq!(calls.len(), expected_calls);
    assert!(
        calls
            .iter()
            .all(|call| !call.headers.contains_key("x-api-key"))
    );
}

#[tokio::test]
async fn archive_and_unaired_suspects_are_hidden_and_locally_revealable() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("VisionQuest")
        .tvmaze(fake.tvmaze_url())
        .size(180, 40)
        .build();
    let hidden = landed(&mut driver, "3 suspect").await;
    assert!(hidden.contains("2 of 5") && hidden.contains("S01E04") && hidden.contains("S01E06"));
    assert!(!hidden.contains("CAKES"));
    assert!(hidden.contains("x hide suspect"));
    assert_eq!(fake.tvmaze_calls()[0].query["q"], ["VisionQuest"]);
    assert_tvmaze_has_no_key(&fake, 1);
    driver.press_char('x');
    let shown = driver.paint();
    assert!(shown.contains("5 of 5") && shown.contains("3 suspect shown"));
    assert!(shown.contains("showing suspect"));
    for title in ["iso", "7z", "CAKES"] {
        assert!(row(&shown, title).contains('!'));
    }
    let move_to = |driver: &mut TuiDriver, title: &str| {
        let index: usize = row(&shown, title)
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        driver.press_char('g');
        for _ in 1..index {
            driver.press_char('j');
        }
    };
    move_to(&mut driver, "iso");
    driver.press(Enter);
    let archive = driver.paint();
    assert!(archive.contains("archive token"), "{archive}");
    move_to(&mut driver, "CAKES");
    let details = driver.paint();
    assert!(
        details.contains("unaired") && details.contains("airs"),
        "{details}"
    );
    driver.press_char('x');
    assert!(!driver.paint().contains("CAKES"));
    assert_eq!(fake.search_queries(), ["VisionQuest"]);
    assert_tvmaze_has_no_key(&fake, 1);
}

#[tokio::test]
async fn tvmaze_failure_leaves_search_loaded_and_film_never_requests_dates() {
    let fake = FakeProwlarr::start().await;
    {
        let mut state = fake.lock();
        state.tvmaze_status = 500;
        state.tvmaze_body = Some(b"fixture-private-body".to_vec());
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .tvmaze(fake.tvmaze_url())
        .size(160, 40)
        .build();
    let film = landed(&mut driver, "3 of 5").await;
    assert!(!row(&film, "3 of 5").contains("suspect"));
    assert_tvmaze_has_no_key(&fake, 0);
    submit(&mut driver, "VisionQuest S01E05");
    let show = landed(&mut driver, "air dates unavailable").await;
    assert!(show.contains("CAKES") && row(&show, "3 of 5").contains("2 suspect"));
    for absent in [
        "HTTP 500",
        "fixture-private-body",
        "next S01E05",
        "search failed",
    ] {
        assert!(!show.contains(absent), "{show}");
    }
    driver.press_char('d');
    let review = driver.paint();
    assert!(
        review.contains("Air dates unavailable") && review.contains("y grab 1"),
        "{review}"
    );
    assert!(!review.contains("fixture-private-body"));
    driver.press(Enter);
    assert!(fake.posts().is_empty());
    assert_tvmaze_has_no_key(&fake, 1);
}

#[tokio::test]
async fn pending_review_waits_for_the_warning_then_requires_a_new_answer_for_the_same_target() {
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    {
        let mut state = fake.lock();
        state.tvmaze_gate = Some(hold.clone());
        state.search_payloads.insert(
            "1".into(),
            json!([{
                "title":"VisionQuest S01E05 Firewall CAKES", "guid":"reviewed",
                "indexerId":1, "protocol":"torrent", "seeders":90,
            }]),
        );
        state.search_payloads.insert("2".into(), json!([]));
        state
            .tvmaze_shows
            .insert("VisionQuest".into(), visionquest_show(local_today()));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("VisionQuest S01E05")
        .tvmaze(fake.tvmaze_url())
        .size(120, 35)
        .build();
    landed(&mut driver, "CAKES").await;
    driver.press_char('d');
    let pending = driver.paint();
    assert!(
        pending.contains("checking air dates") && !pending.contains("y grab"),
        "{pending}"
    );
    driver.press_char('y');
    assert!(driver.report_text().is_empty());
    hold.release();
    // Even after processing a worker reply, unpainted evidence cannot authorize.
    tokio::time::timeout(Duration::from_secs(5), driver.app.update())
        .await
        .unwrap();
    driver.press_char('y');
    assert!(driver.report_text().is_empty());
    let warning = visible(&mut driver, "unaired, airs").await;
    assert!(
        warning.contains("CAKES") && warning.contains("y grab 1"),
        "{warning}"
    );
    assert!(fake.posts().is_empty());
    driver.press_char('y');
    visible(&mut driver, "1 grabbed").await;
    assert_eq!(fake.posts(), [post(1, "reviewed")]);
}

#[tokio::test]
async fn late_schedule_refines_visible_suspects_and_complete_library_packs() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    episodes(root.path(), "VisionQuest", &["S01E04", "S02E01-E02"]);
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    {
        let mut state = fake.lock();
        state.tvmaze_gate = Some(hold.clone());
        let mut releases = visionquest_releases();
        releases.push(json!({"title":"VisionQuest S02 1080p WEB OWNEDPACK","guid":"owned-pack","indexerId":1,"protocol":"torrent","seeders":90}));
        releases.push(json!({"title":"VisionQuest S01 1080p WEB PARTIALPACK","guid":"mid-season","indexerId":1,"protocol":"torrent","seeders":80}));
        state.search_payloads.insert("1".into(), json!(releases));
        let mut schedule = visionquest_show(local_today());
        schedule["_embedded"]["episodes"]
            .as_array_mut()
            .unwrap()
            .extend([
                json!({"season":2,"number":1,"airdate":"2020-01-01"}),
                json!({"season":2,"number":2,"airdate":"2020-01-02"}),
            ]);
        state.tvmaze_shows.insert("VisionQuest".into(), schedule);
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("VisionQuest")
        .library_root(root.path())
        .hide_in_library(true)
        .tvmaze(fake.tvmaze_url())
        .size(160, 30)
        .build();
    let before = landed(&mut driver, "1 owned").await;
    assert!(
        before.contains("CAKES") && before.contains("2 suspect") && before.contains("OWNEDPACK")
    );
    assert!(!before.contains("next S01E05"));
    recorded("held TVmaze", || fake.tvmaze_calls().len() == 1).await;
    let position: usize = row(&before, "OWNEDPACK")
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    driver.press_char('g');
    for _ in 1..position {
        driver.press(Down);
    }
    driver.press_char('d');
    assert!(driver.paint().contains("checking air dates"));
    hold.release();
    let review = visible(&mut driver, "y grab 1").await;
    assert!(
        review.contains("owned — VisionQuest") && review.contains("(complete)"),
        "{review}"
    );
    driver.press(Esc);
    assert!(fake.posts().is_empty());
    let after = landed(&mut driver, "2 owned").await;
    assert!(
        after.contains("3 suspect")
            && after.contains("next S01E05")
            && after.contains("PARTIALPACK"),
        "{after}"
    );
    assert!(!after.contains("CAKES") && !after.contains("OWNEDPACK"));
    driver.press_char('l');
    assert!(row(&driver.paint(), "OWNEDPACK").contains('◆'));
    assert_tvmaze_has_no_key(&fake, 1);
    assert_eq!(fake.search_queries(), ["VisionQuest"]);
}

#[tokio::test]
async fn late_airdates_follow_restored_cache_but_not_successful_replacement() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    for replacement in ["cancel", "failure", "success"] {
        let fake = FakeProwlarr::start().await;
        let dates = Gate::new();
        fake.lock().tvmaze_gate = Some(dates.clone());
        let mut driver = TuiDriver::builder(&fake.url)
            .query("VisionQuest S01E05")
            .library_root(root.path())
            .tvmaze(fake.tvmaze_url())
            .size(160, 40)
            .build();
        let previous = landed(&mut driver, "2 suspect").await;
        assert!(previous.contains("CAKES"));
        recorded("original TVmaze call", || fake.tvmaze_calls().len() == 1).await;
        let searches = Gate::new();
        if replacement == "cancel" {
            fake.lock().search_gate = Some(searches.clone());
        }
        if replacement == "failure" {
            fake.set_fail_searches(1);
        }
        submit(&mut driver, "movie");
        match replacement {
            "success" => {
                landed(&mut driver, "3 of 5").await;
            }
            "failure" => {
                landed(&mut driver, "HTTP 500").await;
            }
            _ => recorded("replacement search", || fake.raw_search_calls().len() == 4).await,
        }
        dates.release();
        // Updating the saved outcome is an invisible mailbox event. Search
        // replies are either all held or already consumed, so none can join it.
        if replacement != "success" {
            tokio::time::timeout(Duration::from_secs(5), async {
                while driver.app.update().await {}
            })
            .await
            .expect("late schedule applied to previous cache");
        } else {
            driver.settle(Duration::from_millis(150)).await;
        }
        let current = driver.paint();
        assert!(query(&current).contains("movie"));
        assert!(!current.contains("CAKES") && !current.contains("next S01E05"));
        if replacement != "success" {
            driver.press(Esc);
            let restored = driver.paint();
            assert!(
                query(&restored).contains("VisionQuest S01E05"),
                "{replacement}:\n{restored}"
            );
            assert!(
                restored.contains("next S01E05") && restored.contains("3 suspect"),
                "{restored}"
            );
            assert!(!restored.contains("CAKES"));
        }
        searches.release();
        assert_eq!(fake.search_queries(), ["VisionQuest S01E05", "movie"]);
        assert_tvmaze_has_no_key(&fake, 1);
    }
}

fn catalog(fake: &FakeProwlarr) -> TempDir {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let mut state = fake.lock();
    let schedule: Vec<_> = (1..=5).map(|n| json!({"season":1,"number":n,"airdate": if n<=4 { "2020-01-01" } else { "2099-12-10" }})).collect();
    for (i, (name, status)) in [
        ("Alpha", Some("Running")),
        ("Bravo", Some("Running")),
        ("Ended", Some("Ended")),
        ("Remake", Some("Running")),
        ("Remake", Some("Running")),
        ("Unknown", None),
        ("Upcoming", Some("Running")),
    ]
    .into_iter()
    .enumerate()
    {
        episodes(
            root.path(),
            name,
            if name == "Upcoming" {
                &["S01E01", "S01E02", "S01E03", "S01E04"]
            } else {
                &["S01E01", "S01E03"]
            },
        );
        state
            .tvmaze_catalog
            .push(json!({"id":i+1,"name":name,"status":status,"_embedded":{"episodes":schedule}}));
    }
    state.search_payloads.insert("1".into(), json!([
        {"indexerId":1,"protocol":"torrent","title":"Alpha S01E04 1080p ENG","guid":"alpha","seeders":80},
        {"indexerId":1,"protocol":"torrent","title":"Bravo S01E04 1080p ENG","guid":"bravo","seeders":70},
        {"indexerId":1,"protocol":"torrent","title":"Other S01E04 1080p ENG","guid":"other","seeders":60}
    ]));
    state.search_payloads.insert("2".into(), json!([]));
    root
}

async fn up_next(fake: &FakeProwlarr, root: &TempDir) -> TuiDriver {
    let mut driver = TuiDriver::builder(&fake.url)
        .library_root(root.path())
        .tvmaze(fake.tvmaze_url())
        .size(120, 35)
        .build();
    let splash = visible(&mut driver, "library index ready").await;
    assert!(splash.contains("Ctrl+N up next"), "{splash}");
    driver.press_ctrl('n');
    let initial = driver.paint();
    assert!(
        initial.contains("Unchecked (6)") && !initial.contains("search all ready"),
        "{initial}"
    );
    assert_tvmaze_has_no_key(fake, 0);
    driver
}

#[tokio::test]
async fn up_next_retries_rate_limit_and_searches_only_ready_then_reuses_cache() {
    let fake = FakeProwlarr::start().await;
    let root = catalog(&fake);
    let mut driver = up_next(&fake, &root).await;
    // Persistent 429 retries up to 3 times (4 total requests) then stops cleanly.
    fake.lock().tvmaze_status = 429;
    driver.press_char('r');
    visible(&mut driver, "try again later").await;
    assert_tvmaze_has_no_key(&fake, 4);
    assert!(fake.raw_search_calls().is_empty());
    // Transient 429 waits, retries automatically, and finishes without pressing r again.
    {
        let mut st = fake.lock();
        st.tvmaze_status = 200;
        st.tvmaze_rate_limits = 1;
    }
    driver.press_char('r');
    let schedule = visible(&mut driver, "Schedule check complete").await;
    for expected in [
        "READY Alpha",
        "S01E04 · 1 older gap",
        "upcoming S01E05",
        "READY Bravo",
        "1 caught up · 1 ended · 2 issues",
        "a search all ready",
    ] {
        assert!(
            schedule.contains(expected),
            "missing {expected}:\n{schedule}"
        );
    }
    // `z` expands the collapsed section to reveal caught up / ended / unmatched shows.
    driver.press_char('z');
    let expanded = driver.paint();
    for expected in [
        "no unique matching series",
        "caught up",
        "running status unknown",
    ] {
        assert!(
            expanded.contains(expected),
            "missing {expected}:\n{expanded}"
        );
    }
    driver.press_char('z');
    driver.press_char('i');
    assert!(driver.paint().contains("2099-12-10"));
    driver.press(Esc);
    fake.lock().failing_indexers.insert("2".into());
    driver.press_char('a');
    let complete = visible(&mut driver, "Search complete").await;
    assert!(complete.contains("1 indexer(s) failed"));
    let searches = fake.raw_search_calls();
    assert_eq!(fake.search_queries(), ["Alpha S01E04", "Bravo S01E04"]);
    assert_eq!(searches.len(), 4);
    assert!(searches.iter().all(|call| call["categories"] == ["5000"]));
    // 4 persistent 429s + 1 transient 429 + 6 catalog lookups + 5 unique schedules.
    let dates = 16;
    assert_tvmaze_has_no_key(&fake, dates);
    driver.press(Enter);
    let alpha = driver.paint();
    assert!(query(&alpha).contains("Alpha S01E04") && alpha.contains("1 of 3"));
    assert!(alpha.contains("indexer YTS failed") && !alpha.contains("Bravo"));
    assert!(alpha.contains("Up Next: 2 ready"), "{alpha}");
    assert!(alpha.contains("Ctrl+G/Esc up next"), "{alpha}");
    driver.press_char('d');
    assert!(driver.paint().contains("Grab 1 release?"));
    driver.press_char('n');
    // Esc returns directly to Up Next from results opened via Up Next.
    driver.press(Esc);
    let reopened = driver.paint();
    assert!(
        reopened.contains("Enter open results") && !reopened.contains("search all ready"),
        "{reopened}"
    );
    driver.press(Down);
    driver.press(Enter);
    let bravo = driver.paint();
    assert!(query(&bravo).contains("Bravo S01E04") && bravo.contains("1 of 3"));
    assert!(!bravo.contains("Alpha"));
    // Grabbing Bravo marks it `✓` in Up Next and decrements header count to 1 ready.
    driver.confirm_grab();
    driver
        .until("bravo grabbed", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    let after_grab = driver.paint();
    assert!(after_grab.contains("Up Next: 1 ready"), "{after_grab}");
    // Starting another search from Up Next results and cancelling it restores
    // both the cached listings AND the Esc-back-to-Up-Next origin.
    let hold = Gate::new();
    fake.lock().search_gate = Some(hold.clone());
    driver.press_char('/');
    driver.type_text("dune");
    driver.press(Enter);
    recorded("held replacement", || {
        fake.raw_search_calls().len() > searches.len()
    })
    .await;
    driver.press(Esc);
    hold.release();
    let restored = driver.settle(Duration::from_millis(150)).await;
    assert!(restored.contains("Bravo S01E04"), "{restored}");
    assert!(restored.contains("Ctrl+G/Esc up next"), "{restored}");
    driver.press(Esc);
    let back_in_up_next = driver.paint();
    assert!(
        back_in_up_next.contains("✓ Bravo") && back_in_up_next.contains("grabbed"),
        "{back_in_up_next}"
    );
    // Reopening after grabbing Bravo auto-advances onto the last remaining ready show (Alpha).
    driver.press(Enter);
    driver.confirm_grab();
    driver
        .until("alpha grabbed", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    let zero_ready = driver.paint();
    assert!(zero_ready.contains("Up Next: 0 ready"), "{zero_ready}");
    assert_tvmaze_has_no_key(&fake, dates);
    assert_eq!(fake.posts().len(), 2);
}

#[tokio::test]
async fn up_next_disabled_or_cancelled_never_completes_an_implicit_search_or_grab() {
    let fake = FakeProwlarr::start().await;
    let root = catalog(&fake);
    let mut disabled = TuiDriver::builder(&fake.url)
        .library_root(root.path())
        .build();
    visible(&mut disabled, "library index ready").await;
    disabled.press_ctrl('n');
    assert!(disabled.paint().contains("TVmaze is disabled"));
    assert_tvmaze_has_no_key(&fake, 0);
    assert!(fake.raw_search_calls().is_empty());
    drop(disabled);
    let mut driver = up_next(&fake, &root).await;
    driver.press_char('r');
    visible(&mut driver, "Schedule check complete").await;
    let hold = Gate::new();
    fake.lock().search_gate = Some(hold.clone());
    driver.press_char('a');
    recorded("Alpha fan-out", || fake.raw_search_calls().len() == 2).await;
    driver.press(Esc);
    assert!(driver.paint().contains("Search cancelled"));
    hold.release();
    let cancelled = driver.settle(Duration::from_millis(250)).await;
    assert!(!cancelled.contains("exact listings"));
    assert_eq!(fake.search_queries(), ["Alpha S01E04"]);
    driver.press(Esc);
    assert!(!driver.paint().contains("search all ready"));
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn cached_group_posts_only_its_explicitly_confirmed_folded_alternate() {
    let fake = FakeProwlarr::start().await;
    let root = catalog(&fake);
    let english = "Alpha S01E04 720p WEB-DL ENG x264";
    let unknown = "Alpha S01E04 1080p WEB-DL x265";
    let foreign = "Alpha S01E04 1080p WEB-DL ITA ENG SUBS x265";
    let wrong = "Alpha S01E06 2160p WEB-DL ENG x265";
    {
        let mut state = fake.lock();
        let mirror_hash = "b".repeat(40);
        state.search_payloads.insert("1".into(), json!([
            {"indexerId":1,"protocol":"torrent","title":english,"guid":"english","seeders":10,"infoHash":"a".repeat(40)},
            {"indexerId":1,"protocol":"torrent","title":foreign,"guid":"foreign-mirror","seeders":100,"infoHash":mirror_hash},
            {"indexerId":1,"protocol":"torrent","title":wrong,"guid":"wrong-episode","seeders":150,"infoHash":"c".repeat(40)}
        ]));
        state.search_payloads.insert("2".into(), json!([
            {"indexerId":2,"protocol":"torrent","title":unknown,"guid":"untagged-alternate","seeders":50,"infoHash":mirror_hash}
        ]));
    }
    let mut driver = up_next(&fake, &root).await;
    driver.press_char('r');
    visible(&mut driver, "Schedule check complete").await;
    driver.press(Enter);
    let cached = visible(&mut driver, "1 not exact episode").await;
    let searches = fake.raw_search_calls();
    assert_eq!(fake.search_queries(), ["Alpha S01E04"]);
    assert!(
        cached.contains("▾2") && cached.contains("1 not exact episode"),
        "{cached}"
    );
    // 1080p untagged ranks #1 above 720p ENG; pick the alternate (720p ENG),
    // fold the group, and confirm grabbing only that folded alternate.
    driver.type_text("j zd");
    let confirm = driver.paint();
    assert!(confirm.contains("Grab 1 release?") && confirm.contains(english));
    for absent in [unknown, foreign, wrong] {
        assert!(!confirm.contains(absent));
    }
    assert!(fake.posts().is_empty());
    driver.press_char('y');
    driver
        .until("alternate grab applied", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    assert_eq!(fake.posts(), [post(1, "english")]);
    driver.press_ctrl('n');
    // Reopening after grabbing Alpha advances cursor to READY Bravo; `j` moves to ✓ Alpha.
    driver.press_char('j');
    driver.press(Enter);
    assert!(driver.paint().contains("▾2"));
    assert_eq!(fake.raw_search_calls(), searches);
    assert_eq!(fake.posts(), [post(1, "english")]);
}

#[tokio::test]
async fn cached_exact_episode_admits_covering_range_but_not_pack_or_gaps() {
    let fake = FakeProwlarr::start().await;
    let root = catalog(&fake);
    let titles = [
        "Alpha S01E04 1080p ENG Exact",
        "Alpha S01E03-E05 720p ENG Range",
        "Alpha S01E03 WrongEpisode",
        "Other Alpha S01E04 WrongShow",
        "Alpha S01E03E05 Gap",
        "Alpha S01 pack WrongPack",
    ];
    let payload: Vec<_> = titles.into_iter().enumerate().map(|(i,title)| json!({"indexerId":1,"protocol":"torrent","title":title,"seeders":50,"guid":format!("identity-{i}")})).collect();
    fake.lock()
        .search_payloads
        .insert("1".into(), json!(payload));
    let mut driver = up_next(&fake, &root).await;
    driver.press_char('r');
    visible(&mut driver, "Schedule check complete").await;
    driver.press(Enter);
    let cached = visible(&mut driver, "4 not exact episode").await;
    let searches = fake.raw_search_calls();
    assert!(
        cached.contains("4 not exact episode") && cached.contains("2 of 6"),
        "{cached}"
    );
    for token in ["Exact", "Range"] {
        assert!(cached.contains(token));
    }
    for token in ["WrongEpisode", "WrongShow", "Gap", "WrongPack"] {
        assert!(!cached.contains(token));
    }
    assert_eq!(fake.raw_search_calls(), searches);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn up_next_grab_attribution_distinguishes_failed_partial_and_season_pack_grabs() {
    let fake = FakeProwlarr::start().await;
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    episodes(root.path(), "Alpha", &["S01E01"]);
    {
        let mut s = fake.lock();
        s.tvmaze_catalog.push(json!({
            "id": 1,
            "name": "Alpha",
            "status": "Running",
            "_embedded": {
                "episodes": [
                    {"season": 1, "number": 1, "airdate": "2020-01-01"},
                    {"season": 1, "number": 2, "airdate": "2020-01-08"},
                    {"season": 1, "number": 3, "airdate": "2020-01-15"},
                    {"season": 1, "number": 4, "airdate": "2020-01-22"},
                    {"season": 1, "number": 5, "airdate": "2020-01-29"}
                ]
            }
        }));
        s.search_payloads.insert(
            "1".into(),
            json!([
                {"indexerId": 1, "protocol": "torrent", "title": "Alpha S01E02 1080p ENG", "seeders": 30, "guid": "ep2"},
                {"indexerId": 1, "protocol": "torrent", "title": "Alpha S01 Complete 1080p WEB-DL", "seeders": 20, "guid": "pack"}
            ]),
        );
        s.search_payloads.insert("2".into(), json!([]));
    }

    let mut driver = TuiDriver::builder(&fake.url)
        .library_root(root.path())
        .tvmaze(fake.tvmaze_url())
        .size(120, 35)
        .build();
    visible(&mut driver, "library index ready").await;
    driver.press_ctrl('n');
    driver.press_char('r');
    visible(&mut driver, "Schedule check complete").await;
    driver.press(Enter);
    visible(&mut driver, "1 of 2").await;
    // Season search defaults to packs; press `m` to include episodes too.
    driver.press_char('m');
    visible(&mut driver, "Alpha S01E02").await;

    // A failed grab must never mark Alpha grabbed or drop Up Next ready count.
    fake.lock().fail_grab_guids.insert("ep2".into());
    driver.confirm_grab();
    driver
        .until("failed grab", |s| {
            s.contains("Grab complete with failures") && s.contains("0 grabbed · ✗ 1 failed (Alpha")
        })
        .await;
    let after_fail = driver.paint();
    assert!(after_fail.contains("Up Next: 1 ready"), "{after_fail}");
    driver.press(Esc); // close Grab complete with failures modal

    // A successful single-episode grab of S01E02 keeps S01E03-E05 ready and actionable.
    fake.lock().fail_grab_guids.clear();
    driver.confirm_grab();
    driver
        .until("partial grab", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    let after_partial = driver.paint();
    assert!(
        after_partial.contains("Up Next: 1 ready"),
        "{after_partial}"
    );
    driver.press(Esc);
    let up_next_partial = driver.paint();
    assert!(
        up_next_partial.contains("READY Alpha")
            && up_next_partial.contains("submitted S01E02")
            && up_next_partial.contains("S01E03–E05"),
        "{up_next_partial}"
    );

    // Re-searching Alpha targets remaining S01E03-E05; grabbing S01 Complete finishes all ready episodes.
    driver.press(Enter);
    visible(&mut driver, "1 pack").await;
    driver.press_char('m');
    visible(&mut driver, "Alpha S01 Complete").await;
    driver.press_char('k');
    driver.confirm_grab();
    driver
        .until("pack grab", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    let after_pack = driver.paint();
    assert!(after_pack.contains("Up Next: 0 ready"), "{after_pack}");
    driver.press(Esc);
    let up_next_done = driver.paint();
    assert!(
        up_next_done.contains("✓ Alpha") && up_next_done.contains("grabbed"),
        "{up_next_done}"
    );
}

async fn ordinary_episode_results(fake: &FakeProwlarr) -> (TempDir, TuiDriver) {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    episodes(root.path(), "Alpha", &["S01E01"]);
    episodes(root.path(), "Bravo", &["S01E01"]);
    {
        let mut s = fake.lock();
        s.tvmaze_catalog.push(json!({
            "id": 1,
            "name": "Alpha",
            "status": "Running",
            "_embedded": {
                "episodes": [
                    {"season": 1, "number": 1, "airdate": "2020-01-01"},
                    {"season": 1, "number": 2, "airdate": "2020-01-08"},
                    {"season": 1, "number": 3, "airdate": "2020-01-15"}
                ]
            }
        }));
        s.tvmaze_catalog.push(json!({
            "id": 2,
            "name": "Bravo",
            "status": "Running",
            "_embedded": {
                "episodes": [
                    {"season": 1, "number": 1, "airdate": "2020-01-01"},
                    {"season": 1, "number": 2, "airdate": "2020-01-08"}
                ]
            }
        }));
        s.search_payloads.insert(
            "1".into(),
            json!([
                {"indexerId": 1, "protocol": "torrent", "title": "Alpha S01E02 1080p ENG", "seeders": 30, "guid": "a2"},
                {"indexerId": 1, "protocol": "torrent", "title": "Alpha S01E03 1080p ENG", "seeders": 25, "guid": "a3"},
                {"indexerId": 1, "protocol": "torrent", "title": "Bravo S01E02 1080p ENG", "seeders": 20, "guid": "b2"}
            ]),
        );
        s.search_payloads.insert("2".into(), json!([]));
    }

    let mut driver = TuiDriver::builder(&fake.url)
        .library_root(root.path())
        .tvmaze(fake.tvmaze_url())
        .size(120, 35)
        .build();
    visible(&mut driver, "library index ready").await;

    driver.type_text("Alpha S01E02");
    driver.press(Enter);
    visible(&mut driver, "Alpha S01E02 ENG").await;
    (root, driver)
}

// Ordinary results can land before the air-date lookup enables confirmation.
async fn confirm_ordinary_grab(driver: &mut TuiDriver) {
    driver.press_char('d');
    let review = visible(driver, "y grab").await;
    assert!(review.contains("n cancel"), "{review}");
    driver.press_char('y');
}

#[tokio::test]
async fn up_next_first_check_skips_only_successful_ordinary_episode_grabs() {
    let fake = FakeProwlarr::start().await;
    let (_root, mut driver) = ordinary_episode_results(&fake).await;
    fake.lock().fail_grab_guids.insert("a3".into());
    fake.lock().lost_grab_guids.insert("b2".into());
    driver.press_char('a');
    confirm_ordinary_grab(&mut driver).await;
    // Wait for the foreground result, not just a worker-completed progress dialog.
    visible(&mut driver, "1 grabbed · ✗ 2 failed (").await;
    assert_eq!(fake.posts().len(), 3);
    driver.press(Esc);

    // All three POSTs finished before Up Next had any rows or schedules.
    driver.press_ctrl('n');
    driver.press_char('r');
    let checked = visible(&mut driver, "Schedule check complete").await;
    assert!(checked.contains("submitted S01E02"), "{checked}");
    driver.press_char('a');
    visible(&mut driver, "Search complete").await;
    assert_eq!(
        fake.search_queries(),
        ["Alpha S01E02", "Alpha S01E03", "Bravo S01E02"]
    );
}

#[tokio::test]
async fn up_next_first_check_applies_ordinary_season_pack_to_its_show_only() {
    let fake = FakeProwlarr::start().await;
    let root = catalog(&fake);
    fake.lock().search_payloads.insert("1".into(), json!([
        {"indexerId":1,"protocol":"torrent","title":"Alpha S01 Complete 1080p ENG","guid":"pack","seeders":80}
    ]));
    let mut driver = TuiDriver::builder(&fake.url)
        .library_root(root.path())
        .tvmaze(fake.tvmaze_url())
        .size(120, 35)
        .build();
    visible(&mut driver, "library index ready").await;
    driver.type_text("Alpha S01");
    driver.press(Enter);
    visible(&mut driver, "1 of 1").await;
    confirm_ordinary_grab(&mut driver).await;
    driver
        .until("ordinary pack applied", |screen| {
            screen.contains("1 grabbed") && !screen.contains("Grab complete")
        })
        .await;
    assert_eq!(fake.posts(), [post(1, "pack")]);
    driver.press_ctrl('n');
    driver.press_char('r');
    let checked = visible(&mut driver, "Schedule check complete").await;
    assert!(
        checked.contains("✓ Alpha") && checked.contains("submitted S01E04"),
        "{checked}"
    );
    driver.press_char('a');
    visible(&mut driver, "Search complete").await;
    assert_eq!(fake.search_queries(), ["Alpha S01", "Bravo S01E04"]);
}

#[tokio::test]
async fn pending_grab_completing_during_up_next_search_cancels_stale_exact_search_and_keeps_queue()
{
    let fake = FakeProwlarr::start().await;
    let (_root, mut driver) = ordinary_episode_results(&fake).await;
    let grab_hold = Gate::new();
    fake.lock().grab_gate = Some(grab_hold.clone());
    confirm_ordinary_grab(&mut driver).await;
    driver.press(Esc); // hide GrabProgress while grab is in flight

    // Open Up Next, check dates, and start `a` (Alpha S01E02 first, Bravo S01E02 queued)
    // while search_gate holds the Alpha S01E02 search in flight.
    driver.press_ctrl('n');
    driver.press_char('r');
    visible(&mut driver, "Schedule check complete").await;
    let search_hold = Gate::new();
    fake.lock().search_gate = Some(search_hold.clone());
    driver.press_char('a');
    recorded("Alpha S01E02 search in flight", || {
        fake.search_queries().iter().any(|q| q == "Alpha S01E02")
            && fake.raw_search_calls().len() >= 4
    })
    .await;

    // Complete the pending Alpha S01E02 grab while Alpha S01E02 search is in flight.
    // The stale Alpha S01E02 search must be cancelled and replaced by Alpha S01E03,
    // and Bravo S01E02 in the queue must still run.
    grab_hold.release();
    visible(&mut driver, "Alpha S01E03").await;
    search_hold.release();
    visible(&mut driver, "Search complete").await;

    let queries = fake.search_queries();
    assert!(
        queries.iter().any(|q| q == "Alpha S01E03") && queries.iter().any(|q| q == "Bravo S01E02"),
        "expected Alpha S01E03 and queued Bravo S01E02 to run: {queries:?}"
    );
    // Opening Alpha's cached result must show Alpha S01E03 (not Alpha S01E02 relabeled as S01E03).
    driver.press(Enter);
    let opened = visible(&mut driver, "Alpha S01E03 ENG").await;
    assert!(!opened.contains("Alpha S01E02 ENG"), "{opened}");
}
