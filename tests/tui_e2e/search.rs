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
        failed.contains("TV (5000)")
            && !failed.contains("Movies (2000)")
            && !failed.contains("Flagged.Film")
    );
    assert!(!failed.contains("pending"));
    driver.press(Esc);
    let restored = driver.paint();
    assert!(
        restored.contains("Movies (2000)")
            && restored.contains("3 of 5")
            && !restored.contains("TV (5000)")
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
