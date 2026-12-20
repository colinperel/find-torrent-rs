use super::*;
use trova::models::SortOrder;

fn film(indexer: u64, title: &str, guid: &str, hash: Option<&str>, seeders: u64) -> Value {
    json!({"title":title,"indexerId":indexer,"protocol":"torrent","guid":guid,"infoHash":hash,"seeders":seeders})
}

#[tokio::test]
async fn progressive_picks_post_the_exact_listing_for_each_hash_relationship() {
    for (first, relationship, early) in [
        (1, "different", false),
        (2, "different", false),
        (1, "same", false),
        (2, "same", false),
        (1, "missing", false),
        (2, "missing", false),
        (1, "same", true),
        (1, "conflicting", false),
    ] {
        let fake = FakeProwlarr::start().await;
        let hold = Gate::new();
        let a = "AA".repeat(20);
        let b = "BB".repeat(20);
        let lower = a.to_ascii_lowercase();
        let guids = if relationship == "same" {
            ["mirror-1", "mirror-2"]
        } else {
            ["shared-guid"; 2]
        };
        let hashes = match relationship {
            "same" => [Some(a.as_str()), Some(lower.as_str())],
            "different" => [Some(a.as_str()), Some(b.as_str())],
            "conflicting" => [Some(a.as_str()); 2],
            _ => [None; 2],
        };
        {
            let mut state = fake.lock();
            state
                .indexer_gates
                .insert((3 - first).to_string(), hold.clone());
            for indexer in 1..=2 {
                let i = indexer as usize - 1;
                let mut target = film(
                    indexer,
                    &format!("Film {indexer}"),
                    guids[i],
                    hashes[i],
                    indexer * 10,
                );
                if relationship == "conflicting" {
                    target["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{b}"));
                }
                let peer = film(
                    indexer,
                    &format!("Peer {indexer}"),
                    &format!("peer-{indexer}"),
                    None,
                    30,
                );
                state
                    .search_payloads
                    .insert(indexer.to_string(), json!([target, peer]));
            }
        }
        let picked = format!("Film {first}");
        let other = format!("Film {}", 3 - first);
        let mut driver = TuiDriver::builder(&fake.url)
            .query("movie")
            .sort(SortOrder::Seeders)
            .size(150, 40)
            .build();
        let live = visible(&mut driver, &picked).await;
        assert!(live.contains("1/2 indexers answered") && !live.contains(&other));
        driver.type_text("j ");
        assert!(row(&driver.paint(), &picked).contains('▪'));
        if early {
            driver.press_char('d');
            assert!(driver.paint().contains("Grab 1 release?"));
        }
        hold.release();
        driver
            .until("both indexers landed", |s| {
                s.contains("Peer 1") && s.contains("Peer 2") && !s.contains("Esc cancels")
            })
            .await;
        if !early {
            let screen = driver.paint();
            assert!(row(&screen, &picked).contains('▪'));
            let y = screen
                .lines()
                .position(|line| line.contains(&picked))
                .unwrap() as u16;
            assert_eq!(driver.cell(0, y).bg, ratatui::style::Color::DarkGray);
            if relationship == "same" {
                assert!(!screen.contains(&other));
            } else {
                assert!(!row(&screen, &other).contains('▪'));
            }
            // A picked mirror wins while eligible only. Hiding it must not
            // transfer the pick, or let d implicitly choose its visible mirror.
            if relationship == "same" && first == 2 {
                driver.press_ctrl('f');
                driver.paste(&other);
                driver.press(Esc);
                let filtered = driver.paint();
                assert!(!filtered.contains(&picked));
                assert!(!row(&filtered, &other).contains('▪'));
                assert!(!driver.footer().contains("d review"));
                driver.press_char('d');
                assert!(driver.paint().contains("picked listings unavailable"));
                assert!(fake.posts().is_empty());
                driver.press_ctrl('f');
                driver.press_ctrl('u');
                driver.press(Esc);
                assert!(row(&driver.paint(), &picked).contains('▪'));
            }
            if relationship == "missing" && first == 2 {
                // The marked row moved when indexer 1 inserted a peer ahead
                // of it. A partial replacement has the same listings but
                // different picks, which must not leak back on cancellation.
                let blocked = Gate::new();
                fake.lock()
                    .indexer_gates
                    .insert("2".into(), blocked.clone());
                submit(&mut driver, "replacement");
                visible(&mut driver, "1/2 indexers answered").await;
                driver.press_char(' ');
                assert!(row(&driver.paint(), "Peer 1").contains('▪'));
                driver.press(Esc);
                let restored = driver.paint();
                assert!(query(&restored).contains("movie"));
                assert!(row(&restored, &picked).contains('▪'));
                assert!(!row(&restored, "Peer 1").contains('▪'));
                assert_eq!(driver.cell(0, y).bg, ratatui::style::Color::DarkGray);
                blocked.release();
            }
            // Even with the cursor on an unpicked peer, d acts on the pick.
            driver.type_text("gd");
        }
        let confirm = driver.paint();
        assert!(
            confirm.contains("Grab 1 release?")
                && confirm
                    .lines()
                    .any(|line| line.contains('│') && line.contains(&picked)),
            "{first}/{relationship}/{early}: {confirm}"
        );
        assert!(fake.posts().is_empty());
        driver.press_char('y');
        driver
            .until("success applied", |s| {
                s.contains("1 grabbed") && !s.contains("Grab complete")
            })
            .await;
        assert_eq!(fake.posts(), [post(first, guids[first as usize - 1])]);
        assert!(row(&driver.paint(), &picked).contains('✓'));
        if relationship == "same" {
            // Refitting text cannot change the displayed representative.
            // A new filter pass, now without the pick preference, can.
            driver.resize(160, 40);
            assert!(row(&driver.paint(), &picked).contains('✓'));
            driver.type_text("ee");
            assert!(row(&driver.paint(), "Film 2").contains('✓'));
            driver.type_text("Gd");
            let repeat = driver.paint();
            assert!(
                repeat
                    .lines()
                    .any(|line| line.contains('│') && line.contains("Film 2")),
                "{repeat}"
            );
            assert!(repeat.contains("Already grabbed this session"), "{repeat}");
            assert_eq!(fake.posts().len(), 1);
        }
    }
}

#[tokio::test]
async fn folded_and_expanded_alternate_picks_remain_distinct_from_the_group_head() {
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    let lower = "Fixture Show S01E02 720p WEB-DL LOW";
    let higher = "Fixture Show S01E02 1080p WEB-DL HIGH";
    {
        let mut state = fake.lock();
        state.indexer_gates.insert("2".into(), hold.clone());
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let mut first = film(1, lower, "encode-low", Some(&a), 20);
        first["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{b}"));
        state.search_payloads.insert("1".into(), json!([first]));
        state.search_payloads.insert(
            "2".into(),
            json!([film(2, higher, "encode-high", Some(&b), 80)]),
        );
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("show")
        .show(1)
        .sort(SortOrder::Seeders)
        .size(150, 40)
        .build();
    let live = visible(&mut driver, "LOW").await;
    assert!(live.contains("1/2 indexers answered"));
    driver.press_char(' ');
    assert!(row(&driver.paint(), "LOW").contains('▪'));
    hold.release();
    let expanded = landed(&mut driver, "HIGH").await;
    assert!(row(&expanded, "HIGH").contains("▾2"));
    assert!(row(&expanded, "LOW").contains('▪') && !row(&expanded, "HIGH").contains('▪'));
    // Folding the dominant group hides LOW and moves its pick onto the badge.
    driver.press_char('z');
    let folded = driver.paint();
    assert!(
        row(&folded, "HIGH").contains("▸2") && row(&folded, "HIGH").contains("[1 version picked]")
    );
    assert!(!row(&folded, "HIGH").contains('▪') && !folded.contains("LOW"));
    driver.press_char('d');
    let confirm = driver.paint();
    assert!(confirm.contains(lower) && !confirm.contains(higher));
    driver.press_char('y');
    driver
        .until("first success applied", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    assert_eq!(fake.posts(), [post(1, "encode-low")]);
    driver.press_char('z');
    let expanded = driver.paint();
    assert!(row(&expanded, "LOW").contains('✓') && !row(&expanded, "HIGH").contains('✓'));
    driver.press_char('j');
    driver.confirm_grab();
    driver
        .until("second success applied", |s| {
            s.contains("1 grabbed") && !s.contains("Grab complete")
        })
        .await;
    assert_eq!(fake.posts(), [post(1, "encode-low"), post(1, "encode-low")]);
    assert_eq!(fake.raw_search_calls().len(), 2);
}
