use super::*;
use std::fs;
use tui_harness::fixtures::make_library;

#[tokio::test]
async fn search_renders_library_mark_and_local_filter_changes_do_not_refetch() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .library_root(root.path())
        .size(150, 40)
        .build();
    let loaded = landed(&mut driver, "1 owned").await;
    assert!(
        loaded.contains("3 of 5 shown · 1 owned │ 2 excluded: 1 non-torrent · 1 under 5 seeders")
    );
    assert!(row(&loaded, "Flagged.Film").contains('◆'));
    assert!(!row(&loaded, "SECOND").contains('◆') && !row(&loaded, "NOGUID").contains('◆'));
    driver.press_char('p');
    assert!(driver.paint().contains("NOPROTO"));
    driver.type_text("sl");
    assert!(!driver.paint().contains("Flagged.Film"));
    assert_eq!(fake.raw_search_calls().len(), 2);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn overlapping_rescans_refresh_ownership_without_changing_the_grab_target() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let shows = root.path().join("TV Shows");
    let owned = root.path().join("Movies/Flagged Film (2012)");
    fs::remove_dir(&shows).unwrap();
    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url)
        .query("movie")
        .library_root(root.path())
        .hide_in_library(true)
        .size(160, 40)
        .build();
    let initial = landed(&mut driver, "1 owned").await;
    assert!(!initial.contains("Flagged.Film"));
    assert!(initial.contains("TV library check skipped"));
    driver.press_char('L');
    let pending = driver.paint();
    assert!(
        pending.contains("keeping previous matches")
            && pending.contains("TV library check skipped")
    );
    fs::remove_dir(&owned).unwrap();
    fs::create_dir(&shows).unwrap();
    fs::create_dir(root.path().join("Movies/Movie (2012)")).unwrap();
    // Neither scan's completion can be applied until the foreground pumps its
    // mailbox: the second command retires the first snapshot before it lands.
    driver.press_char('L');
    assert!(!driver.paint().contains("Flagged.Film"));
    driver.type_text("lgd");
    let target = "Flagged.Film.2012.1080p.GOOD";
    let before = driver.paint();
    assert!(
        before.contains(target) && before.contains("owned — Flagged Film (2012)"),
        "{before}"
    );
    let after = driver
        .until("fresh scan applied while confirmation is open", |s| {
            !s.contains("library scanning") && !s.contains("keeping previous matches")
        })
        .await;
    assert!(
        after.contains("Grab 1 release?") && after.contains(target),
        "{after}"
    );
    assert!(
        !after.contains("owned —") && !after.contains("Flagged Film (2012)"),
        "{after}"
    );
    driver.press(Esc);
    let stable = driver.settle(Duration::from_millis(150)).await;
    assert!(!row(&stable, "Flagged.Film").contains('◆'));
    assert!(row(&stable, "SECOND").contains('◆') && row(&stable, "NOGUID").contains('◆'));
    assert!(!stable.contains("TV library check skipped"));
    driver.press_char('l');
    let hidden = driver.paint();
    assert!(
        hidden.contains("Flagged.Film") && !hidden.contains("SECOND") && !hidden.contains("NOGUID")
    );
    assert_eq!(fake.raw_search_calls().len(), 2);
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn hostile_tracker_fields_are_printable_in_table_details_and_confirmation() {
    let fake = FakeProwlarr::start().await;
    let mut hostile = tui_harness::fixtures::hostile_release();
    hostile["title"] = json!("Movie.2012.HOSTILE\x1b]52;c;synthetic-marker\x07");
    hostile["protocol"] = json!("torrent");
    fake.lock()
        .search_payloads
        .insert("1".into(), json!([hostile]));
    fake.lock().search_payloads.insert("2".into(), json!([]));
    let mut driver = TuiDriver::builder(&fake.url)
        .query("hostile")
        .size(160, 40)
        .build();
    let table = landed(&mut driver, "HOSTILE").await;
    assert!(table.contains("Bad"));
    driver.press(Enter);
    let details = driver.paint();
    assert!(details.contains("EEEE") && details.contains("Mov") && details.contains("ies"));
    driver.press_char('d');
    let confirm = driver.paint();
    assert!(confirm.contains("Grab 1 release?") && confirm.contains("HOSTILE"));
    for text in [table, details, confirm] {
        assert!(!text.contains(['\x1b', '\x07']));
    }
    driver.press(Esc);
    assert!(fake.posts().is_empty());
    assert!(driver.osc.is_empty() && driver.opened_urls.is_empty());
}

#[tokio::test]
async fn dominant_library_hidden_shows_prominent_owned_banner_until_revealed() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let fake = FakeProwlarr::start().await;
    {
        let mut state = fake.lock();
        state.search_payloads.insert(
            "1".into(),
            json!([
                {"title":"Flagged.Film.2012.2160p.REMUX","protocol":"torrent","seeders":90,"guid":"f1","indexerId":1,"infoHash":"1111111111111111111111111111111111111111"},
                {"title":"Flagged.Film.2012.1080p.BluRay","protocol":"torrent","seeders":60,"guid":"f2","indexerId":1,"infoHash":"2222222222222222222222222222222222222222"},
                {"title":"Flagged.Film.2012.720p.WEB-DL","protocol":"torrent","seeders":30,"guid":"f3","indexerId":1,"infoHash":"3333333333333333333333333333333333333333"},
                {"title":"Flagged.Film.Soundtrack.2012.FLAC","protocol":"torrent","seeders":20,"guid":"f4","indexerId":1,"infoHash":"4444444444444444444444444444444444444444"}
            ]),
        );
        state.search_payloads.insert("2".into(), json!([]));
    }
    let mut driver = TuiDriver::builder(&fake.url)
        .query("flagged")
        .library_root(root.path())
        .hide_in_library(true)
        .size(140, 30)
        .build();
    let loaded = landed(&mut driver, "is already owned").await;
    assert!(
        loaded.contains("◆ Flagged Film (2012) is already owned — 3 releases hidden · l show"),
        "{loaded}"
    );
    driver.press_char('l');
    let revealed = driver.paint();
    assert!(!revealed.contains("is already owned"), "{revealed}");
    assert!(revealed.contains("4 of 4"), "{revealed}");
}
