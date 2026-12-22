use super::*;

async fn batch(fake: &FakeProwlarr) -> TuiDriver {
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(150, 40)
        .build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char('a');
    driver.confirm_grab();
    driver
}

#[tokio::test]
async fn only_the_painted_confirmation_accepts_yes() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    landed(&mut driver, "3 of 5").await;
    driver.type_text("dy");
    assert!(driver.report_text().is_empty());
    assert!(driver.paint().contains("Grab 1 release?"));
    driver.paste("y\r");
    driver.type_text("nd");
    driver.press(crossterm::event::KeyCode::Tab);
    driver.press(Enter);
    assert!(driver.report_text().is_empty());
    assert!(driver.paint().contains("y grab 1"));
    assert!(fake.posts().is_empty());
    driver.press(Enter);
    visible(&mut driver, "1 grabbed").await;
    assert_eq!(fake.posts(), [post(1, FIRST)]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_terminal_flush_does_not_arm_confirmation() {
    use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend};
    use std::io;

    struct BrokenDisplay;
    impl io::Write for BrokenDisplay {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char('d');
    let viewport = Viewport::Fixed(driver.screen.backend().buffer().area);
    let mut broken = Terminal::with_options(
        CrosstermBackend::new(BrokenDisplay),
        TerminalOptions { viewport },
    )
    .unwrap();
    assert_eq!(
        driver.app.paint(&mut broken).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    driver.press_char('y');
    assert!(driver.report_text().is_empty());
    assert!(driver.paint().contains("y grab 1"));
    driver.press_char('n');
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn reopening_confirmation_keeps_both_buttons_visible_without_results_shortcuts() {
    let fake = FakeProwlarr::start().await;
    // Three picks fill the scroll area and put the buttons on the stale toast's border.
    let mut driver = TuiDriver::builder(&fake.url)
        .query("rich")
        .size(80, 16)
        .build();
    landed(&mut driver, "4 of 6").await;
    driver.type_text("adnd");
    let screen = driver.paint();
    assert!(screen.contains("Grab 3 releases?"), "{screen}");
    assert!(
        screen.contains("n cancel") && screen.contains("y grab 3"),
        "{screen}"
    );
    assert!(!screen.contains("nothing grabbed"), "{screen}");
    assert_eq!(driver.footer().trim(), "Ctrl+G/Esc back", "{screen}");
    // A flush at a size that clips the choices is not a usable review.
    driver.resize(16, 16);
    assert!(!driver.paint().contains("y grab 3"));
    driver.press_char('y');
    driver.press(Esc);
    driver.resize(80, 16);
    assert!(driver.footer().contains("d review 3"));
    assert!(driver.report_text().is_empty());
}

#[tokio::test]
async fn bulk_and_single_pick_skip_ungrabbable_rows_without_posting() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(150, 40)
        .build();
    landed(&mut driver, "3 of 5").await;
    assert!(!driver.footer().contains("A clear picks"));
    driver.press_char('a');
    let picked = driver.paint();
    assert!(picked.contains("1 not grabbable skipped"));
    assert!(driver.footer().contains("A clear picks"));
    assert!(driver.footer().contains("d review 2 picks"));
    assert!(row(&picked, "Flagged.Film").contains('▪') && row(&picked, "SECOND").contains('▪'));
    assert!(row(&picked, "NOGUID").contains('–'));
    driver.resize(80, 24);
    let footer = driver.footer();
    for hint in ["Space unpick", "Enter details", "f filters", "d review 2"] {
        assert!(footer.contains(hint), "missing {hint}: {footer}");
    }
    driver.press_char('G');
    let footer = driver.footer();
    assert!(
        !footer.contains("Space") && footer.contains("d review"),
        "{footer}"
    );
    driver.press_char('A');
    assert!(!driver.footer().contains("d review"));
    driver.press_char(' ');
    let skipped = driver.paint();
    assert!(skipped.contains("cannot be grabbed"));
    assert!(row(&skipped, "NOGUID").contains('–'));
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn failed_first_grab_does_not_abort_batch_and_failed_marks_clear() {
    let fake = FakeProwlarr::start().await;
    {
        let mut state = fake.lock();
        state.fail_grab_guids.insert(FIRST.into());
        state.grab_fail_message = "private upstream reply\x1b]52;c;fixture\x07".into();
    }
    let mut driver = batch(&fake).await;
    let done = driver
        .until("failed batch applied", |s| {
            s.contains("Grab complete with failures") && !s.contains("grabbing —")
        })
        .await;
    assert!(done.contains("1 grabbed · ✗ 1 failed"));
    assert_eq!(fake.posts(), [post(1, FIRST), post(2, SECOND)]);
    assert_eq!(driver.app.exit_code(), 1);
    let report = driver.report_text();
    assert!(report.starts_with("1 grabbed, 1 failed\n"));
    assert!(report.contains("Flagged.Film.2012.1080p.GOOD"));
    assert!(report.contains("HTTP 500"));
    for forbidden in ["private upstream reply", "\x1b", "\x07"] {
        assert!(!report.contains(forbidden) && !done.contains(forbidden));
    }
    driver.press(Enter);
    assert!(!driver.paint().contains('▪'));
    driver.press_char('D');
    let log = driver.paint();
    assert!(
        log.contains("Session grab log") && log.contains("Total: 1 grabbed · 1 failed"),
        "{log}"
    );
    driver.press(Esc);
    assert!(!driver.paint().contains("Session grab log"));
}

#[tokio::test]
async fn lost_ack_is_unknown_and_never_replayed_even_with_duplicate_pick() {
    let fake = FakeProwlarr::start().await;
    let guid = "https://tracker.invalid/download?passkey=fixture-private-guid";
    {
        let mut state = fake.lock();
        state.lost_grab_guids.insert(guid.into());
        let mut first = releases_default().remove(0);
        first["guid"] = json!(guid);
        state.search_payloads.insert("1".into(), json!([first,
            {"title":"Another Listing","indexerId":1,"guid":guid,"protocol":"torrent","seeders":50}
        ]));
        state
            .search_payloads
            .insert("2".into(), json!([releases_default()[1]]));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(150, 40)
        .build();
    landed(&mut driver, "3 of 3").await;
    driver.press_char('a');
    driver.confirm_grab();
    let dialog = visible(&mut driver, "Grab complete with failures").await;
    assert_eq!(fake.posts(), [post(1, guid), post(2, SECOND)]);
    assert_eq!(driver.app.exit_code(), 1);
    let report = driver.report_text();
    for text in [dialog, report] {
        let text_without_border = text.replace('│', " ");
        let line = text_without_border
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(line.contains("outcome is unknown"), "{text}");
        assert!(
            line.contains("check Prowlarr history before retrying"),
            "{text}"
        );
        assert!(!line.contains("fixture-private-guid"));
    }
}

#[tokio::test]
async fn grab_progress_can_hide_reopen_and_animate_then_clear_marks_after_resort() {
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    fake.lock().grab_gate = Some(hold.clone());
    let mut driver = batch(&fake).await;
    recorded("first POST", || fake.posts().len() == 1).await;
    let sending = visible(&mut driver, "sending").await;
    driver.tick_after(Duration::from_secs(1));
    assert_ne!(row(&sending, "sending"), row(&driver.paint(), "sending"));
    driver.press(Esc);
    assert!(!driver.paint().contains("Esc hides this"));
    driver.press_char('s');
    driver.press_char('d');
    assert!(driver.paint().contains("Esc hides this"));
    hold.release();
    let done = driver
        .until("successful batch applied", |s| {
            s.contains("2 grabbed") && !s.contains("Grab complete") && !s.contains("grabbing —")
        })
        .await;
    assert!(
        !done.contains("Esc hides this") && !done.contains('▪'),
        "{done}"
    );
    assert_eq!(fake.posts(), [post(1, FIRST), post(2, SECOND)]);
    driver.tick_after(Duration::from_secs(3));
    let final_screen = driver.paint();
    driver.tick_after(Duration::from_secs(4));
    assert_eq!(driver.paint(), final_screen);
}

#[tokio::test]
async fn quit_choices_keep_working_wait_or_drop_only_unstarted_grabs() {
    for choice in ["keep", "wait", "now"] {
        let fake = FakeProwlarr::start().await;
        let hold = Gate::new();
        fake.lock().grab_gate = Some(hold.clone());
        let mut driver = batch(&fake).await;
        recorded("in-flight POST", || fake.posts().len() == 1).await;
        visible(&mut driver, "sending").await;
        driver.press_ctrl('q');
        let guard = driver.paint();
        assert!(
            guard.contains("1 request in flight · 1 queued") && guard.contains("keep working"),
            "{guard}"
        );
        driver.press(Esc);
        assert!(driver.paint().contains("Esc hides this"));
        driver.press_char('q');
        assert!(driver.paint().contains("keep working"));
        if choice == "now" {
            driver.press_char('q');
        } else {
            driver.press(Enter);
            if choice == "keep" {
                driver.press_char('q');
                driver.press(Esc);
            }
        }
        assert!(
            !driver.app.exiting(),
            "{choice}: first request is still held"
        );
        assert_eq!(fake.posts(), [post(1, FIRST)]);
        hold.release();
        if choice == "keep" {
            visible(&mut driver, "2 grabbed").await;
            assert!(!driver.app.exiting());
        } else {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !driver.app.exiting() {
                    driver.app.update().await;
                }
            })
            .await
            .unwrap();
        }
        if choice == "now" {
            assert_eq!(fake.posts(), [post(1, FIRST)]);
            assert_eq!(driver.app.exit_code(), 1);
            assert_eq!(
                driver.report_text(),
                "1 grabbed, 0 failed, 1 not sent\n  ✓ 1. Flagged.Film.2012.1080p.GOOD\n  not sent (quit before their turn): 2\n"
            );
        } else {
            assert_eq!(fake.posts(), [post(1, FIRST), post(2, SECOND)]);
            assert_eq!(driver.app.exit_code(), 0);
            assert_eq!(
                driver.report_text(),
                "2 grabbed, 0 failed\n  ✓ 1. Flagged.Film.2012.1080p.GOOD\n  ✓ 2. Movie.2012.720p.SECOND\n"
            );
        }
    }
}

#[tokio::test]
async fn shared_grab_target_is_deduplicated_within_each_explicit_batch() {
    for fail in [false, true] {
        let fake = FakeProwlarr::start().await;
        {
            let mut state = fake.lock();
            state.search_payloads.insert("1".into(), json!([
                {"title":"First Movie 2010","indexerId":1,"guid":"shared","protocol":"torrent","seeders":50},
                {"title":"Second Movie 2010","indexerId":1,"guid":"shared","protocol":"torrent","seeders":40}
            ]));
            state.search_payloads.insert("2".into(), json!([]));
            if fail {
                state.fail_grab_guids.insert("shared".into());
            }
        }
        let mut driver = TuiDriver::builder(&fake.url)
            .query("movie")
            .size(150, 40)
            .build();
        landed(&mut driver, "2 of 2").await;
        for confirmed in 0..2 {
            driver.type_text("ad");
            let confirm = driver.paint();
            assert!(confirm.contains("shares a Prowlarr target"), "{confirm}");
            if confirmed > 0 {
                let warning = if fail {
                    "Previous outcome unknown"
                } else {
                    "Already grabbed this session"
                };
                assert!(confirm.contains(warning), "{confirm}");
            }
            assert_eq!(fake.posts().len(), confirmed);
            driver.press_char('y');
            if fail {
                driver
                    .until("failed batch applied", |s| {
                        s.contains("Grab complete with failures") && !s.contains("grabbing —")
                    })
                    .await;
                driver.press(Enter);
            } else {
                driver
                    .until("successful batch applied", |s| {
                        s.contains("✓ 1 grabbed")
                            && !s.contains("Grab complete")
                            && !s.contains("grabbing —")
                    })
                    .await;
            }
            assert_eq!(fake.posts(), vec![post(1, "shared"); confirmed + 1]);
            assert!(!driver.paint().contains('▪'));
        }
        assert_eq!(
            driver
                .report_text()
                .matches("shares a Prowlarr target")
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn overlapping_listing_cancels_replacement_mark_without_disturbing_active_grab() {
    let fake = FakeProwlarr::start().await;
    let hash = "AA".repeat(20);
    let grab_hold = Gate::new();
    let search_hold = Gate::new();
    {
        let mut state = fake.lock();
        state.grab_gate = Some(grab_hold.clone());
        state.search_payloads.insert(
            "1".into(),
            json!([
                {"title":"Overlap.Film.2024.1080p","indexerId":1,"guid":"overlap-1","protocol":"torrent","infoHash":hash,"seeders":50}
            ]),
        );
        state.search_payloads.insert("2".into(), json!([]));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("alpha")
        .size(160, 40)
        .build();
    landed(&mut driver, "Overlap.Film").await;
    driver.press_char(' ');
    driver.confirm_grab();
    driver.until("grabbing", |s| s.contains("Grabbing…")).await;
    driver.press(Esc);

    fake.lock()
        .indexer_gates
        .insert("2".into(), search_hold.clone());
    submit(&mut driver, "beta");
    let partial = visible(&mut driver, "Overlap.Film").await;
    assert!(partial.contains("Ctrl+G/Esc cancel search"), "{partial}");
    driver.press_char(' ');
    assert!(row(&driver.paint(), "Overlap.Film").contains('▪'));

    driver.press(Esc);
    let restored = driver.paint();
    assert!(query(&restored).contains("alpha"), "{restored}");
    // The applied pick stays marked until its running batch finishes,
    // as it would without the replacement.
    assert!(row(&restored, "Overlap.Film").contains('▪'), "{restored}");

    // Active grab is preserved: `d` opens progress rather than failing on stale marks.
    driver.press_char('d');
    assert!(driver.paint().contains("batch keeps running"));
    driver.press(Esc);

    grab_hold.release();
    let done = driver
        .until("grab finished", |s| s.contains("✓ 1 grabbed"))
        .await;
    let finished = row(&done, "Overlap.Film");
    assert!(finished.contains('✓') && !finished.contains('▪'), "{done}");
    assert!(!done.contains("picked"), "{done}");
    assert_eq!(fake.posts(), [post(1, "overlap-1")]);
    search_hold.release();
}

#[tokio::test]
async fn picks_cleared_toast_only_shows_when_batch_actually_clears_all_picks() {
    let fake = FakeProwlarr::start().await;
    let grab_hold = Gate::new();
    fake.lock().grab_gate = Some(grab_hold.clone());
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(160, 40)
        .build();
    landed(&mut driver, "3 of 5").await;

    // 1. Cursor-row grab without `Space` marks does not toast "picks cleared".
    driver.confirm_grab();
    driver.until("grabbing", |s| s.contains("Grabbing…")).await;
    grab_hold.release();
    let cursor_done = driver
        .until("cursor grab done", |s| {
            s.contains("✓ 1 grabbed") && !s.contains("grabbing —")
        })
        .await;
    assert!(!cursor_done.contains("picks cleared"), "{cursor_done}");

    // 2. Picking a second row while the first batch runs leaves marks active, so
    // finishing the first batch does not toast "picks cleared".
    let grab_hold_2 = Gate::new();
    fake.lock().grab_gate = Some(grab_hold_2.clone());
    driver.press_char(' ');
    driver.confirm_grab();
    driver
        .until("grabbing 2", |s| s.contains("Grabbing…"))
        .await;
    driver.press(Esc);
    driver.press_char(' ');
    assert!(row(&driver.paint(), "SECOND").contains('▪'));
    grab_hold_2.release();
    let partial_done = driver
        .until("first batch done", |s| {
            s.contains("✓ 1 grabbed") && !s.contains("d progress")
        })
        .await;
    assert!(!partial_done.contains("picks cleared"), "{partial_done}");
    assert!(partial_done.contains("1 picked"), "{partial_done}");

    // 3. Finishing a batch that clears all remaining marks toasts "picks cleared".
    driver.confirm_grab();
    let full_done = driver
        .until("remaining pick cleared", |s| s.contains("picks cleared"))
        .await;
    assert!(full_done.contains("✓ 1 grabbed"), "{full_done}");
}
