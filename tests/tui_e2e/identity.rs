use super::*;
use trova::models::SortOrder;

#[tokio::test]
async fn season_folds_follow_streamed_cursor_and_submit_only_the_reviewed_pack() {
    for first in [1, 2] {
        let fake = FakeProwlarr::start().await;
        let hold = Gate::new();
        let high = "港 Harbor Lights S03 2160p WEB-DL-A";
        let low = "港 Harbor Lights S03 720p WEB-DL-B + Extras";
        {
            let mut state = fake.lock();
            state
                .indexer_gates
                .insert((3 - first).to_string(), hold.clone());
            state
                .search_payloads
                .insert("1".into(), json!([film(1, high, "high", None, 90)]));
            state
                .search_payloads
                .insert("2".into(), json!([film(2, low, "low", None, 30)]));
        }
        let mut driver = TuiDriver::builder(&fake.url)
            .query("Harbor")
            .sort(SortOrder::Largest)
            .no_color(first == 2)
            .size(160, 34)
            .build();
        visible(&mut driver, "Lights").await;
        driver.press_char('s');
        assert!(driver.paint().contains("s season"));
        hold.release();
        let both = landed(&mut driver, "2 shown").await;
        if first == 2 {
            assert!(both.contains("▾2"), "{both}");
            driver.press_char('d');
            assert!(driver.paint().replace("港  ", "港 ").contains(low));
            driver.press_char('n');
            driver.press_char('z');
        }
        for width in [80, 100, 120, 160] {
            driver.resize(width, 34);
            let compact = driver.paint();
            assert!(
                compact.contains("▸2")
                    && compact.contains("1 pack folded")
                    && compact.contains("S03")
                    && compact.contains("+E"),
                "{compact}"
            );
            assert!(!compact.contains("Quality↓"));
            driver.press_char('z');
            let expanded = driver.paint();

            if width == 100 {
                use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};
                let y = expanded
                    .lines()
                    .position(|line| line.contains("↳"))
                    .unwrap() as u16;
                for kind in [
                    MouseEventKind::Down(MouseButton::Left),
                    MouseEventKind::Up(MouseButton::Left),
                ] {
                    driver.send(Event::Mouse(MouseEvent {
                        kind,
                        column: 24,
                        row: y,
                        modifiers: crossterm::event::KeyModifiers::NONE,
                    }));
                }
                driver.press_char('d');
                let clicked = driver.paint();
                assert!(clicked.contains("WEB-DL-B"), "{clicked}");
                driver.press_char('n');
            }
            assert!(
                expanded.contains("▾2")
                    && !expanded.contains("▾2+E")
                    && expanded.contains("+ Extras")
                    && expanded.contains("↳")
                    && expanded.contains("2 of 2 shown"),
                "{expanded}"
            );
            driver.press_char('z');
        }
        driver.type_text("zj z");
        assert!(driver.paint().contains("[1 pack picked]"));
        driver.type_text("sssss");
        assert!(driver.paint().contains("▸2"));
        driver.press_char(' ');
        driver.press_char('d');
        let review = driver.paint();
        assert!(
            review.contains("2 picks for the same season") && review.contains("Grab 2 releases?"),
            "{review}"
        );
        driver.press_char('n');
        driver.type_text(" gd");
        let review = driver.paint();
        assert!(
            review.contains("Grab 1 release?")
                && review.replace("港  ", "港 ").contains(low)
                && !review.contains("2160p WEB-DL-A"),
            "{review}"
        );
        assert!(fake.posts().is_empty());
        driver.press_char('y');
        driver
            .until("alternate delivered", |s| s.contains("1 grabbed"))
            .await;
        driver.paint();
        driver.paint();
        assert_eq!(fake.posts(), [post(2, "low")]);
    }
}

#[tokio::test]
async fn late_head_does_not_rewrite_review_or_resurrect_a_saved_pick() {
    let fake = FakeProwlarr::start().await;
    let late = Gate::new();
    let grab = Gate::new();
    let low = "Coast S02 720p WEB-DL-A";
    let high = "Coast S02 2160p WEB-DL-B";
    {
        let mut state = fake.lock();
        state.indexer_gates.insert("2".into(), late.clone());
        state.grab_gate = Some(grab.clone());
        state
            .search_payloads
            .insert("1".into(), json!([film(1, low, "early", None, 30)]));
        state
            .search_payloads
            .insert("2".into(), json!([film(2, high, "late", None, 90)]));
    }
    let mut d = TuiDriver::builder(&fake.url)
        .query("coast")
        .size(160, 40)
        .sort(SortOrder::Largest)
        .build();
    visible(&mut d, "1/2 indexers answered").await;
    d.type_text("s d");
    assert!(d.paint().contains(low));
    late.release();
    let review = landed(&mut d, "2 of 2 shown").await;
    assert!(review.contains(low) && !review.contains(high), "{review}");
    assert!(fake.posts().is_empty());
    d.press_char('y');
    visible(&mut d, "Grabbing…").await;
    d.press(Esc);
    let pending = Gate::new();
    fake.lock()
        .indexer_gates
        .insert("2".into(), pending.clone());
    submit(&mut d, "replacement");
    visible(&mut d, "Coast S02-A").await;
    d.press_char(' ');
    assert!(d.paint().contains('▪'));
    grab.release();
    d.until("saved batch completion", |s| {
        !s.contains('▪')
            && s.lines()
                .any(|line| line.contains("Coast S02-A") && line.contains('✓'))
    })
    .await;
    d.press(Esc);
    let restored = d.paint();
    assert!(
        query(&restored).contains("coast") && restored.contains("▾2") && !restored.contains("▪"),
        "{restored}"
    );
    assert_eq!(fake.posts(), [post(1, "early")]);
    pending.release();
}

#[tokio::test]
async fn season_mixed_table_counts_and_marks_survive_resize_and_failed_search() {
    let fake = FakeProwlarr::start().await;
    let mut rows: Vec<_> = (0..12)
        .map(|i| {
            film(
                1,
                &format!("Harbor Lights S03 1080p WEB-DL-GRP{i}"),
                &format!("pack{i}"),
                None,
                100 - i,
            )
        })
        .collect();
    for (i, title) in [
        "Harbor Lights S07 1080p",
        "Harbor Lights S07 720p",
        "Harbor Lights S03 Part 1",
        "Coast S03E01 1080p",
        "Coast S03E01 720p",
    ]
    .iter()
    .enumerate()
    {
        rows.push(film(1, title, &format!("loose{i}"), None, 50));
    }
    {
        let mut state = fake.lock();
        state.search_payloads.insert("1".into(), json!(rows));
        state.search_payloads.insert("2".into(), json!([]));
    }
    let mut d = TuiDriver::builder(&fake.url)
        .query("harbor")
        .sort(SortOrder::Largest)
        .no_color(true)
        .size(160, 40)
        .build();
    landed(&mut d, "of 17 shown").await;
    d.type_text("sz  z");
    for width in [80, 100, 120, 160] {
        d.resize(width, 40);
        let screen = d.paint();
        assert!(
            screen.contains("4 of 17 shown")
                && screen.contains("12 packs folded")
                && screen.contains("1 version folded"),
            "{screen}"
        );
        let head = row(&screen, "▸12");
        for cue in ["▪", "S03", "[1 pack picked]"] {
            assert!(head.contains(cue), "{screen}");
        }
        d.press_char('z');
        let open = d.paint();
        assert!(
            open.contains("15 of 17 shown") && open.contains("▾12") && open.contains("↳"),
            "{open}"
        );
        d.press_char('z');
    }
    d.press_ctrl('f');
    d.paste("nonmatching");
    d.press(Esc);
    let empty = d.paint();
    assert!(
        !empty.contains("▸12") && empty.contains("s season"),
        "{empty}"
    );
    d.press_ctrl('f');
    d.press_ctrl('u');
    d.paste("Coast");
    d.press(Esc);
    assert!(d.paint().contains("2 of 17 shown"));
    d.press_char('d');
    let unavailable = d.paint();
    assert!(
        unavailable.contains("picked listings unavailable"),
        "{unavailable}"
    );
    d.press_ctrl('f');
    d.press_ctrl('u');
    d.press(Esc);
    d.type_text("gzj");
    fake.set_fail_searches(1);
    submit(&mut d, "broken");
    landed(&mut d, "HTTP 500").await;
    d.press(Esc);
    let restored = d.paint();
    assert!(
        restored.contains("▾12") && restored.contains("2 picked"),
        "{restored}"
    );
    submit(&mut d, "fresh");
    let fresh = landed(&mut d, "of 17 shown").await;
    assert!(
        fresh.contains("▸12") && !fresh.contains("[1 pack picked]"),
        "{fresh}"
    );
    assert!(fake.posts().is_empty());
}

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
