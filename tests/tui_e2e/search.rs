use super::*;

#[tokio::test]
async fn printable_result_keys_are_text_inside_query_and_escape_returns_focus() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char('/');
    driver.press_ctrl('u');
    driver.type_text("daq At");
    let draft = driver.paint();
    assert!(query(&draft).contains("daq At") && draft.contains("3 of 5"));
    assert!(!driver.app.exiting() && !draft.contains("Grab 1 release?"));
    driver.press(Esc);
    driver.press_char(' ');
    assert!(row(&driver.paint(), "Flagged.Film").contains('▪'));
    assert_eq!(fake.search_queries(), ["movie"]);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn retired_indexer_probe_cannot_replace_newer_discovery() {
    let fake = FakeProwlarr::start().await;
    let hold = Gate::new();
    {
        let mut state = fake.lock();
        state.fail_probes_remaining = 1;
        state.probe_gate = Some(hold.clone());
    }
    let mut driver = TuiDriver::builder(&fake.url).build();
    recorded("startup probe", || {
        fake.lock()
            .requests
            .iter()
            .any(|r| r.path == "/api/v1/indexer")
    })
    .await;
    {
        let mut state = fake.lock();
        // Keep the retired gate registered for fixture teardown, but do not
        // hold the new probe or the search's indexer discovery.
        state.probe_gate = None;
        state
            .indexer_gates
            .insert("retired-probe".into(), hold.clone());
    }
    driver.type_text("movie");
    driver.press(Enter);
    landed(&mut driver, "3 of 5").await;
    visible(&mut driver, "2 indexers").await;
    hold.release();
    let stable = driver.settle(Duration::from_millis(120)).await;
    assert!(stable.contains("3 of 5") && stable.contains("2 indexers"));
    assert!(!stable.contains("HTTP 401") && !stable.contains("r retry"));
    assert_eq!(fake.search_queries(), ["movie"]);
}

#[tokio::test]
async fn cancelled_first_search_keeps_draft_and_old_answers_cannot_overwrite_new_generation() {
    let fake = FakeProwlarr::start().await;
    let old = Gate::new();
    let current = Gate::new();
    fake.lock().search_gate = Some(old.clone());
    let mut driver = TuiDriver::builder(&fake.url).build();
    visible(&mut driver, "2 indexers").await;
    driver.type_text("movie");
    driver.press(Enter);
    recorded("old generation", || fake.raw_search_calls().len() == 2).await;
    assert!(driver.paint().contains("Esc cancels"));
    driver.press(Esc);
    let cancelled = driver.paint();
    assert!(query(&cancelled).contains("movie"));
    assert!(!cancelled.contains("Esc cancels") && !cancelled.contains("Flagged.Film"));
    {
        let mut state = fake.lock();
        state.search_gate = Some(current.clone());
        state
            .indexer_gates
            .insert("retired-search".into(), old.clone());
    }
    submit(&mut driver, "nothing");
    recorded("new generation", || fake.raw_search_calls().len() == 4).await;
    old.release();
    let still_pending = driver.settle(Duration::from_millis(50)).await;
    assert!(
        query(&still_pending).contains("nothing")
            && still_pending.contains("0/2 indexers answered")
    );
    assert!(!still_pending.contains("Flagged.Film"));
    current.release();
    landed(&mut driver, "0 of 0").await;
    assert_eq!(fake.search_queries(), ["movie", "nothing"]);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn failed_category_replacement_restores_applied_categories_and_result_focus() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .categories(&[2000])
        .size(160, 40)
        .build();
    landed(&mut driver, "3 of 5").await;
    fake.set_fail_searches(1);
    driver.press_char('f');
    driver.press_ctrl('u');
    driver.paste("tv");
    driver.press(Enter);
    let failed = landed(&mut driver, "HTTP 500").await;
    assert!(
        failed.contains("Search: TV")
            && !failed.contains("Search: Movies")
            && !failed.contains("Flagged.Film")
    );
    assert!(!failed.contains("pending"));
    driver.press(Esc);
    let restored = driver.paint();
    assert!(
        restored.contains("Search: Movies")
            && restored.contains("3 of 5")
            && !restored.contains("Search: TV")
    );
    driver.press_char(' ');
    assert!(row(&driver.paint(), "Flagged.Film").contains('▪'));
    let calls = fake.search_params();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["categories"], ["2000"]);
    assert_eq!(calls[1]["categories"], ["5000"]);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn replacement_wait_disallows_picks_but_local_filters_apply_on_landing() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(160, 40)
        .build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char(' ');
    let hold = Gate::new();
    fake.lock().search_gate = Some(hold.clone());
    submit(&mut driver, "other");
    assert!(driver.paint().contains("Esc cancels"));
    driver.type_text(" adp");
    let pending = driver.paint();
    assert!(
        !pending.contains("Flagged.Film")
            && !pending.contains("Grab 1 release?")
            && !pending.contains('▪')
    );
    assert!(fake.posts().is_empty());
    hold.release();
    let settled = landed(&mut driver, "4 of 5").await;
    assert!(settled.contains("NOPROTO") && !settled.contains('▪'));
    assert_eq!(fake.search_queries(), ["movie", "other"]);
}

#[tokio::test]
async fn empty_restricted_search_counts_only_its_indexer_and_stays_loaded_on_resize() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("nothing")
        .indexer("YTS")
        .size(80, 24)
        .build();
    let empty = landed(&mut driver, "0 of 0").await;
    assert!(
        empty.contains("1 indexer answered") && !empty.contains("2 indexers answered"),
        "{empty}"
    );
    driver.resize(120, 40);
    assert!(driver.paint().contains("0 of 0"));
    let calls = fake.raw_search_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["indexerIds"], ["2"]);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn cancelling_partial_replacement_discards_marks_and_group_overrides_when_restoring() {
    let fake = FakeProwlarr::start().await;
    {
        let mut state = fake.lock();
        state.search_payloads.insert(
            "1".into(),
            json!([
                {"title":"Fixture Show S01E02 1080p WEB-DL HIGH","indexerId":1,"guid":"shared-1","protocol":"torrent","seeders":50},
                {"title":"Fixture Show S01E02 720p WEB-DL LOW","indexerId":1,"guid":"shared-2","protocol":"torrent","seeders":40},
                {"title":"Alpha.Only.2024.720p.HDTV-x264","indexerId":1,"guid":"alpha-1","protocol":"torrent","seeders":30}
            ]),
        );
        state.search_payloads.insert("2".into(), json!([]));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("alpha")
        .size(160, 40)
        .build();
    let initial = landed(&mut driver, "Alpha.Only").await;
    // The 2-row encode group is dominant and starts auto-expanded (`▾2`).
    assert!(
        row(&initial, "HIGH").contains("▾2") && initial.contains("3 of 3"),
        "{initial}"
    );

    let hold = Gate::new();
    {
        let mut state = fake.lock();
        state.indexer_gates.insert("2".into(), hold.clone());
        state.search_payloads.insert(
            "1".into(),
            json!([
                {"title":"Fixture Show S01E02 1080p WEB-DL HIGH","indexerId":1,"guid":"shared-1","protocol":"torrent","seeders":50},
                {"title":"Fixture Show S01E02 720p WEB-DL LOW","indexerId":1,"guid":"shared-2","protocol":"torrent","seeders":40},
                {"title":"Beta.Partial.2024.1080p.WEB-x264","indexerId":1,"guid":"beta-1","protocol":"torrent","seeders":20}
            ]),
        );
    }
    submit(&mut driver, "beta");
    let partial = visible(&mut driver, "Beta.Partial").await;
    assert!(partial.contains("Esc cancels"), "{partial}");
    assert!(
        driver.footer().contains("z collapse 2 versions"),
        "{partial}"
    );
    // Fold the shared encode group and pick Beta.Partial in the pending search.
    driver.press_char('z');
    let folded = driver.paint();
    assert!(
        row(&folded, "HIGH").contains("▸2") && folded.contains("2 of 3"),
        "{folded}"
    );
    assert!(driver.footer().contains("z expand 2 versions"), "{folded}");
    driver.type_text("j ");
    assert!(row(&driver.paint(), "Beta.Partial").contains('▪'));

    // Esc cancels B and restores A: B's marks and group overrides are discarded.
    driver.press(Esc);
    let restored = driver.paint();
    assert!(query(&restored).contains("alpha"), "{restored}");
    assert!(restored.contains("Alpha.Only"), "{restored}");
    assert!(!restored.contains("Beta.Partial"), "{restored}");
    assert!(!restored.contains('▪'), "{restored}");
    assert!(
        row(&restored, "HIGH").contains("▾2") && restored.contains("3 of 3"),
        "group override leaked:\n{restored}"
    );

    // `d` grabs A's cursor row instead of reporting picked listings unavailable.
    driver.press_char('d');
    let confirm = driver.paint();
    assert!(
        confirm.contains("Grab 1 release?"),
        "expected cursor-row grab confirmation:\n{confirm}"
    );
    assert!(
        !confirm.contains("picked listings unavailable"),
        "{confirm}"
    );
    driver.press(Esc);
    hold.release();
}

#[tokio::test]
async fn failed_replacement_restores_the_applied_pick_for_grab() {
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .size(160, 40)
        .build();
    landed(&mut driver, "3 of 5").await;
    driver.press_char(' ');
    assert!(row(&driver.paint(), "Flagged.Film").contains('▪'));

    fake.set_fail_searches(1);
    submit(&mut driver, "broken");
    landed(&mut driver, "HTTP 500").await;

    driver.press(Esc);
    let restored = driver.paint();
    assert!(query(&restored).contains("movie"), "{restored}");
    assert!(restored.contains("3 of 5"), "{restored}");
    assert!(row(&restored, "Flagged.Film").contains('▪'), "{restored}");

    driver.press_char('d');
    let confirm = driver.paint();
    assert!(confirm.contains("Grab 1 release?"), "{confirm}");
    assert!(
        confirm.contains("│   1  Flagged.Film")
            && !confirm
                .lines()
                .any(|line| line.contains('│') && line.contains("SECOND")),
        "{confirm}"
    );
    assert!(
        !confirm.contains("picked listings unavailable"),
        "{confirm}"
    );
}
