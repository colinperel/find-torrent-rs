//! Compare the executable's listing with the settled fullscreen view on the same wire data.
use super::*;
use std::process::{Command, Stdio};
use trova::models::SortOrder;

async fn listings(fake: &FakeProwlarr, query: &str, settled: &str) -> (String, String, String) {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/trova");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "airdates = true\n").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trova"));
    cmd.env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("PROWLARR_API_KEY", "fixture-key")
        .env("PROWLARR_URL", &fake.url)
        .env("TROVA_TVMAZE_URL", fake.tvmaze_url())
        .args([query, "--list-only", "--sort", "prowlarr", "--no-color"])
        .stdin(Stdio::null());
    let output = tokio::task::spawn_blocking(move || cmd.output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let mut driver = TuiDriver::builder(&fake.url)
        .query(query)
        .tvmaze(fake.tvmaze_url())
        .sort(SortOrder::Prowlarr)
        .size(200, 35)
        .no_color(true)
        .build();
    let screen = landed(&mut driver, settled).await;
    assert!(fake.posts().is_empty());
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        screen,
    )
}

#[tokio::test]
async fn partial_answers_keep_target_order_and_identify_each_missing_source() {
    let fake = FakeProwlarr::start().await;
    {
        let mut state = fake.lock();
        state.indexer_payload = Some(json!([
            {"id": 2, "name": "First", "enable": true},
            null,
            {"id": 3, "name": "Missing", "enable": true},
            {"id": 1, "name": "Last", "enable": true}
        ]));
        state.failing_indexers.insert("3".into());
        state.search_payloads.insert(
            "2".into(),
            json!([
                {"title":"First.Film","protocol":"torrent","indexerId":2,"seeders":5},
                {"title":"Below.Floor","protocol":"torrent","indexerId":2,"seeders":4},
                {"title":"Wrong.Protocol","protocol":"usenet","indexerId":2}, null
            ]),
        );
        state.search_payloads.insert(
            "1".into(),
            json!([
                {"title":"Last.Film","protocol":"torrent","indexerId":1,"seeders":100}
            ]),
        );
    }
    let (listing, warnings, screen) = listings(&fake, "Film", "2 of 4 shown").await;
    assert!(
        listing.lines().any(|line| line.starts_with("2 shown ·")),
        "{listing}"
    );
    for rows in [&listing, &screen] {
        assert!(
            !rows.contains("Below.Floor") && !rows.contains("Wrong.Protocol"),
            "{rows}"
        );
        assert!(
            rows.split_once("First.Film")
                .is_some_and(|(_, rest)| rest.contains("Last.Film")),
            "{rows}"
        );
    }
    for diagnostic in [&warnings, &screen] {
        for reason in [
            "indexer Missing failed",
            "HTTP 500",
            "skipped 1 invalid indexer row",
            "skipped 1 invalid release row",
        ] {
            assert!(diagnostic.contains(reason), "{reason}: {diagnostic}");
        }
    }
    assert!(fake.tvmaze_calls().is_empty());
}

#[tokio::test]
async fn schedule_evidence_hides_unaired_episodes_but_failure_only_warns() {
    for (status, settled) in [(200, "3 suspect"), (500, "air dates unavailable")] {
        let fake = FakeProwlarr::start().await;
        fake.lock().tvmaze_status = status;
        let (listing, warnings, screen) = listings(&fake, "VisionQuest", settled).await;
        let failed = status == 500;
        let visible = if failed { 3 } else { 2 };
        assert!(
            listing
                .lines()
                .any(|line| line.starts_with(&format!("{visible} shown ·"))),
            "{listing}"
        );
        assert!(
            screen.contains(&format!("{visible} of 5 shown")),
            "{screen}"
        );
        for rows in [&listing, &screen] {
            assert!(rows.contains("S01E04") && rows.contains("S01E06"), "{rows}");
            assert_eq!(rows.contains("CAKES"), failed, "{rows}");
            assert!(
                !rows.contains(" WEB iso") && !rows.contains("720p 7z"),
                "{rows}"
            );
        }
        assert_eq!(
            warnings.contains("TVmaze air-date check skipped"),
            failed,
            "{warnings}"
        );
        assert_eq!(screen.contains("air dates unavailable"), failed, "{screen}");
        assert_eq!(fake.tvmaze_calls().len(), 2);
    }
}
