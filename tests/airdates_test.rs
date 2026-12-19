#[path = "support/server.rs"]
mod server;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::Request,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::NaiveDate;
use find_torrent::airdates::{AirdatesError, Episode, fetch_optional_schedule, fetch_schedule};
use find_torrent::library::{EpisodeIndex, LibraryScan, episode_progress};
use serde_json::{Value, json};
use server::Server;

async fn fixture(f: impl Fn(Request) -> Response + Clone + Send + Sync + 'static) -> Server {
    let serve = move |r: Request| std::future::ready(f(r));
    Server::start(Router::new().fallback(serve)).await
}
fn payload(episodes: Value) -> Value {
    json!({"name": "Fixture Show", "_embedded": {"episodes": episodes}, "status": " Running "})
}

#[tokio::test]
async fn single_show_sends_only_the_query_and_preserves_incomplete_coverage() {
    let server = fixture(|r| {
        assert_eq!(r.method(), "GET");
        assert_eq!(r.uri().path(), "/tvmaze/singlesearch/shows");
        assert_eq!(r.uri().query(), Some("q=Fixture+Show&embed=episodes"));
        for header in ["x-api-key", "authorization", "cookie"] { assert!(r.headers().get(header).is_none()); }
        Json(payload(json!([
            {"season":1, "number":1, "airdate":"invalid"},
            {"season":1, "number":1, "airdate":" 20000103 ", "type":"regular"},
            {"season":1, "number":1, "airdate":"2002-02-03"},
            {"season":1, "number":2, "airdate":"2000-W01"},
            {"season":1, "number":3, "airdate":"2000W014"},
            {"season":1, "number":4, "airdate":"2000-W01-5"},
            {"season":1, "number":5, "airdate":"2000W01-"},
            {"season":1, "number":6, "airdate":"2000-01-1x"},
            {"season":1, "number":8, "airdate":"20000110xx"},
            {"season":"1","number":9}, {"season":true,"number":9}, {"season":-1,"number":9},
            {"season":1, "number":7, "type":"special"}, {"season":1, "number":0}, {"season":1, "number":"4"},
            {"season":0, "number":1, "type":123, "airdate":"2000-01-03"}
        ]))).into_response()
    }).await;
    let s = fetch_schedule(&(server.url.clone() + "tvmaze/"), "Fixture Show", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(s.status(), Some("Running"));
    assert_eq!(
        s.known_episodes(),
        &[
            (0, 1),
            (1, 1),
            (1, 2),
            (1, 3),
            (1, 4),
            (1, 5),
            (1, 6),
            (1, 8)
        ]
        .into_iter()
        .map(|(s, n)| Episode::new(s, n))
        .collect::<BTreeSet<_>>()
    );
    for ((season, number), d) in [
        ((0, 1), 3),
        ((1, 1), 3),
        ((1, 2), 3),
        ((1, 3), 6),
        ((1, 4), 7),
        // Python's date.fromisoformat ignores bytes after a complete date.
        ((1, 8), 10),
    ] {
        assert_eq!(
            s.airdates().get(&Episode::new(season, number)),
            NaiveDate::from_ymd_opt(2000, 1, d).as_ref()
        );
    }
    assert_eq!(s.airdates().len(), 6);
    assert!(
        s.episode_coverage(NaiveDate::from_ymd_opt(2001, 1, 1).unwrap())
            .complete_seasons
            .is_empty()
    );
}

#[tokio::test]
async fn each_wide_coordinate_retains_one_aired_episode() {
    let mut counts = Vec::new();
    for digits in [
        "4294967296".to_owned(),
        "18446744073709551616".to_owned(),
        "340282366920938463463374607431768211457".to_owned(),
        "9".repeat(4300),
    ] {
        for coordinate in ["season", "number"] {
            let (season, number) = if coordinate == "season" {
                (digits.as_str(), "1")
            } else {
                ("1", digits.as_str())
            };
            let body = format!(
                r#"{{"name":"Fixture Show","_embedded":{{"episodes":[{{"season":{season},"number":{number},"airdate":"2000-01-01"}}]}}}}"#
            );
            let s = fixture(move |_| body.clone().into_response()).await;
            let schedule = fetch_schedule(&s.url, "Fixture Show", false)
                .await
                .unwrap()
                .unwrap();
            let today = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
            let coverage = schedule.episode_coverage(today);
            counts.push(coverage.aired.len());
            if let Some(Episode(s, n)) = coverage.aired.first() {
                assert_eq!(s.to_string(), season);
                assert_eq!(n.to_string(), number);
            }
        }
    }
    assert_eq!(counts, [1; 8]);
}

#[tokio::test]
async fn bulk_lookup_forwards_the_exact_wide_show_id() {
    for id in ["18446744073709551616".to_owned(), "9".repeat(4300)] {
        let search = format!(
            r#"[{{"show":{{"name":"Fixture.Show","id":{id}}}}},{{"show":{{"name":"Fixture Show","id":{id}}}}},{{"show":{{"name":"Fixture Redux","id":1}}}}]"#
        );
        let path = format!("/shows/{id}");
        let s = fixture(move |r| match r.uri().path() {
            "/search/shows" => {
                assert_eq!(r.uri().query(), Some("q=Fixture+Show"));
                search.clone().into_response()
            }
            detail if detail == path => {
                assert_eq!(r.uri().query(), Some("embed=episodes"));
                assert!(!r.headers().contains_key("x-api-key"));
                Json(payload(json!([]))).into_response()
            }
            _ => panic!("incorrect TVmaze detail path"),
        })
        .await;
        let schedule = fetch_schedule(&s.url, "Fixture Show", true)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(schedule.name(), "Fixture Show");
    }
}

#[tokio::test]
async fn coordinate_tokens_keep_existing_type_and_zero_rules() {
    let s = fixture(|_| {
        r#"{"name":"Fixture Show","_embedded":{"episodes":[
            {"season":1.0,"number":11},{"season":1,"number":12.0},{"season":1e0,"number":12},
            {"season":true,"number":13},{"season":1,"number":true},
            {"season":-1,"number":14},{"season":1,"number":-14},
            {"season":1,"number":0},{"season":1,"number":-0},
            {"season":-0,"number":1,"airdate":"2000-01-01"},
            {"season":1,"number":1,"airdate":"2000-01-01"}
        ]}}"#
            .into_response()
    })
    .await;
    let schedule = fetch_schedule(&s.url, "Fixture Show", false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        schedule.known_episodes(),
        &BTreeSet::from([Episode::new(0, 1), Episode::new(1, 1)])
    );
    let today = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
    assert_eq!(
        schedule.episode_coverage(today).aired,
        BTreeSet::from([Episode::new(1, 1)])
    );
}

#[tokio::test]
async fn overlimit_integer_tokens_reject_the_response() {
    let n = "9".repeat(4301);
    let search = format!(r#"[{{"show":{{"name":"Fixture Show","id":{n}}}}}]"#);
    let single = format!(
        r#"{{"name":"Fixture Show","_embedded":{{"episodes":[{{"season":1,"number":1}},{{"season":{n},"number":1}}]}}}}"#
    );
    let s = fixture(move |r| match r.uri().path() {
        "/search/shows" => search.clone().into_response(),
        "/singlesearch/shows" => single.clone().into_response(),
        _ => panic!("unexpected TVmaze endpoint"),
    })
    .await;
    for unique in [false, true] {
        assert_eq!(
            fetch_schedule(&s.url, "Fixture Show", unique)
                .await
                .unwrap_err(),
            AirdatesError::UnexpectedResponse
        );
    }
}

#[tokio::test]
async fn wide_schedule_orders_progress_and_does_not_expand_title_or_file_markers() {
    const FIRST: &str = "18446744073709551616";
    const SECOND: &str = "18446744073709551617";
    const WIDE: &str = "340282366920938463463374607431768211457";
    let body = format!(
        r#"{{"name":"Fixture Show","status":"Running","_embedded":{{"episodes":[
        {{"season":{WIDE},"number":1,"airdate":"2000-01-03"}},
        {{"season":1,"number":{SECOND},"airdate":"2000-01-01"}},
        {{"season":2,"number":1,"airdate":"2000-01-01"}},
        {{"season":1,"number":1,"airdate":"2000-01-01"}},
        {{"season":1,"number":{WIDE},"airdate":"2000-01-03"}},
        {{"season":1,"number":2,"airdate":"2000-01-01"}},
        {{"season":1,"number":{FIRST},"airdate":"2000-01-01"}},
        {{"season":1,"number":3,"airdate":"2000-01-01"}},
        {{"season":{WIDE},"number":2}}
    ]}}}}"#
    );
    let s = fixture(move |_| body.clone().into_response()).await;
    let schedule = fetch_schedule(&s.url, "Fixture Show", false)
        .await
        .unwrap()
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let show_dir = root.path().join("Fixture Show");
    std::fs::create_dir(&show_dir).unwrap();
    for label in ["S01E01", "S01E03", &format!("S01E{FIRST}")] {
        std::fs::File::create(show_dir.join(format!("{label}.mkv"))).unwrap();
    }
    let index = EpisodeIndex::scan(root.path()).unwrap();
    assert_eq!(index.episode_count(), 2);
    let today = NaiveDate::from_ymd_opt(2000, 1, 2).unwrap();
    let future = today.succ_opt().unwrap();
    let owned = index.series().get(schedule.tokens()).unwrap().episodes();
    let progress = episode_progress(&schedule, owned, today);
    let label = |Episode(s, n): &Episode| format!("S{s:02}E{n:02}");
    assert_eq!(
        progress.ready.as_ref().map(label),
        Some(format!("S01E{FIRST}"))
    );
    assert_eq!(progress.backlog, [Episode::new(1, 2)]);
    assert_eq!(
        progress
            .upcoming
            .iter()
            .map(|(day, ep)| (*day, label(ep)))
            .collect::<Vec<_>>(),
        [
            (future, format!("S01E{WIDE}")),
            (future, format!("S{WIDE}E01")),
        ]
    );
    assert!(progress.dates_incomplete);

    // A wide coordinate also participates in the numeric comparison when it
    // is on the owned side of the frontier.
    let mut owned = owned.clone();
    owned.insert(progress.ready.unwrap());
    assert_eq!(
        episode_progress(&schedule, &owned, today)
            .ready
            .as_ref()
            .map(label),
        Some(format!("S01E{SECOND}"))
    );

    let library = Arc::new(LibraryScan::new(None, Some(index)));
    let mut cache = find_torrent::formatting::StatusCache::default();
    let status = cache.render(&library, Some(&schedule), today, 240).unwrap();
    assert_eq!(
        &*status,
        format!(
            "Fixture Show · missing 4: S01E02, S01E{FIRST}–E{SECOND}, S02 (all 1) (latest aired 2000-01-01) · next S01E{WIDE} 2000-01-03"
        )
    );
    assert!(Arc::ptr_eq(
        &status,
        &cache
            .render(&library, Some(&schedule.clone()), today, 240)
            .unwrap()
    ));
    assert_eq!(
        library
            .match_title("Fixture Show S01E01", Some(&schedule), Some(today))
            .as_deref(),
        Some("Fixture Show - S01E01")
    );
    assert_eq!(
        library.match_title(
            &format!("Fixture Show S01E{FIRST}"),
            Some(&schedule),
            Some(today)
        ),
        None
    );

    // All known S01 episodes have aired and all *scannable* S01 episodes are
    // now owned; the pack remains visible because wide episodes are unowned.
    std::fs::File::create(show_dir.join("S01E02.mkv")).unwrap();
    let rescanned = LibraryScan::new(None, EpisodeIndex::scan(root.path()));
    let coverage = schedule.episode_coverage(future);
    assert_eq!(coverage.complete_seasons[&1u64.into()].len(), 6);
    assert!(Arc::ptr_eq(&coverage, &schedule.episode_coverage(future)));
    assert_eq!(
        rescanned.match_title("Fixture Show S01", Some(&schedule), Some(future)),
        None
    );
}

#[tokio::test]
async fn unique_lookup_uses_distinct_ids_and_rechecks_the_detail_name() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let s = fixture(move |r| {
        log.lock().unwrap().push(r.uri().to_string());
        assert!(!r.headers().contains_key("x-api-key"));
        match r.uri().path() {
            "/search/shows" => Json(json!([
                {"show":{"name":"Fixture.Show","id":30}},
                {"show":{"name":"Unrelated","id":20}},
                {"show":{"name":"Fixture Show","id":30}}
            ]))
            .into_response(),
            "/shows/30" => Json(json!({"name":"Unrelated","_embedded":{}})).into_response(),
            _ => panic!("unexpected TVmaze endpoint"),
        }
    })
    .await;
    assert!(
        fetch_schedule(&s.url, "Fixture Show", true)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        &*calls.lock().unwrap(),
        &["/search/shows?q=Fixture+Show", "/shows/30?embed=episodes"]
    );
    for (list, expected) in [
        (json!([]), Ok(())),
        (
            json!([{"show":{"name":"Fixture.Show","id":2}},{"show":{"name":"Fixture Show","id":3}}]),
            Ok(()),
        ),
        (
            json!([{"show":{"name":"Fixture Show","id":0}}]),
            Err(AirdatesError::UnexpectedResponse),
        ),
        (
            json!([{"show":{"name":"Fixture Show","id":"20"}}]),
            Err(AirdatesError::UnexpectedResponse),
        ),
        (
            json!([{"show":{"name":"Fixture Show","id":30.0}}]),
            Err(AirdatesError::UnexpectedResponse),
        ),
        (
            json!([{"show":{"name":"Not The Query","id":true}}]),
            Err(AirdatesError::UnexpectedResponse),
        ),
    ] {
        let s = fixture(move |r| {
            assert_eq!(
                r.uri().path(),
                "/search/shows",
                "must not fetch a guessed detail"
            );
            Json(list.clone()).into_response()
        })
        .await;
        assert_eq!(
            fetch_schedule(&s.url, "Fixture Show", true)
                .await
                .map(|v| assert!(v.is_none())),
            expected
        );
    }
}

#[tokio::test]
async fn unique_detail_accepts_an_exact_show_and_propagates_service_status() {
    for (status, expected) in [
        (StatusCode::OK, Ok(Some("Fixture Show".to_owned()))),
        (StatusCode::NOT_FOUND, Ok(None)),
        (
            StatusCode::TOO_MANY_REQUESTS,
            Err(AirdatesError::RateLimited),
        ),
    ] {
        let s = fixture(move |r| match r.uri().path() {
            "/search/shows" => {
                Json(json!([{"show":{"name":"Fixture Show","id":2}}])).into_response()
            }
            "/shows/2" => (status, Json(payload(json!([])))).into_response(),
            _ => panic!("unexpected TVmaze endpoint"),
        })
        .await;
        let schedule = fetch_schedule(&s.url, "Fixture Show", true).await;
        assert_eq!(schedule.map(|s| s.map(|s| s.name().to_owned())), expected);
    }
}

#[tokio::test]
async fn unknown_schedules_and_bad_payloads_have_separate_outcomes() {
    for (body, outcome) in [
        (json!({"name":"Different Show", "_embedded":{}}), Ok(false)),
        (json!({"name":"Fixture Show", "_embedded":{}}), Ok(true)),
        (
            json!({"name":"Fixture Show"}),
            Err(AirdatesError::UnexpectedResponse),
        ),
        (
            json!({"name":1,"_embedded":{}}),
            Err(AirdatesError::UnexpectedResponse),
        ),
        (
            payload(json!([null])),
            Err(AirdatesError::UnexpectedResponse),
        ),
        (payload(json!(null)), Err(AirdatesError::UnexpectedResponse)),
    ] {
        let s = fixture(move |_| Json(body.clone()).into_response()).await;
        assert_eq!(
            fetch_schedule(&s.url, "Fixture Show", false)
                .await
                .map(|v| v.is_some()),
            outcome
        );
    }
}

#[tokio::test]
async fn a_silent_endpoint_does_not_hold_a_schedule_lookup_indefinitely() {
    // Real socket and response-header timeout; no unroutable addresses or sleep.
    let s = Server::start(Router::new().fallback(std::future::pending::<StatusCode>)).await;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(12),
        fetch_schedule(&s.url, "Fixture Show", false),
    )
    .await
    .expect("TVmaze did not time out waiting for response headers");
    assert_eq!(result.unwrap_err(), AirdatesError::CannotReach("Timeout"));
}

#[tokio::test]
async fn no_redirect_or_error_body_disclosure_and_429_is_distinguishable() {
    for unique in [true, false] {
        for (code, expected) in [
            (
                StatusCode::NOT_FOUND,
                if unique {
                    Err(AirdatesError::Http(StatusCode::NOT_FOUND))
                } else {
                    Ok(())
                },
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                Err(AirdatesError::RateLimited),
            ),
            (
                StatusCode::FOUND,
                Err(AirdatesError::Http(StatusCode::FOUND)),
            ),
            (
                StatusCode::BAD_GATEWAY,
                Err(AirdatesError::Http(StatusCode::BAD_GATEWAY)),
            ),
        ] {
            let s = fixture(move |r| {
                assert!(!r.uri().path().contains("private"));
                (
                    code,
                    [("location", "/private-target")],
                    "private fixture body",
                )
                    .into_response()
            })
            .await;
            let result = fetch_schedule(&s.url, "Fixture Show", unique)
                .await
                .map(|v| assert!(v.is_none()));
            if let Err(e) = &result {
                assert!(!e.to_string().contains("private"));
            }
            assert_eq!(result, expected);
        }
    }
    for bad in ["http://☃/", "http://127.0.0.1/a\u{1}b"] {
        assert_eq!(
            fetch_schedule(bad, "Fixture", false).await.unwrap_err(),
            AirdatesError::CannotReach("InvalidURL")
        );
    }
}

#[tokio::test]
async fn number_sentinel_object_is_not_a_bulk_show_id() {
    const SEARCH: &[u8] =
        br#"[{"show":{"name":"Fixture Show","id":{"$serde_json::private::Number":"1"}}}]"#;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let s = fixture(move |r| {
        log.lock().unwrap().push(r.uri().path().to_owned());
        match r.uri().path() {
            "/search/shows" => SEARCH.into_response(),
            "/shows/1" => Json(payload(json!([]))).into_response(),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    })
    .await;
    let result = fetch_schedule(&s.url, "Fixture Show", true).await;
    assert_eq!(&*calls.lock().unwrap(), &["/search/shows"]);
    assert_eq!(result.unwrap_err(), AirdatesError::UnexpectedResponse);
}

#[tokio::test]
async fn number_sentinel_objects_are_not_episode_coordinates() {
    const SHOW: &[u8] = br#"{"name":"Fixture Show","_embedded":{"episodes":[
        {"season":1,"number":1,"airdate":"2000-01-05"},
        {"season":{"$serde_json::private::Number":"1"},"number":8,"airdate":"2000-01-05"},
        {"season":1,"number":{"$serde_json::private::Number":"9"},"airdate":"2000-01-05"},
        {"season":1,"number":2,"airdate":"2000-01-05"}
    ]}}"#;
    let s = fixture(|_| SHOW.into_response()).await;
    let schedule = fetch_schedule(&s.url, "Fixture Show", false)
        .await
        .unwrap()
        .unwrap();
    let today = NaiveDate::from_ymd_opt(2000, 1, 1).unwrap();
    let airdate = NaiveDate::from_ymd_opt(2000, 1, 5).unwrap();
    assert_eq!(schedule.known_episodes().len(), 2);
    assert_eq!(schedule.airdates().len(), 2);
    assert_eq!(
        schedule.unaired("Fixture Show S01E01-E02", today),
        Some(airdate)
    );
    for title in ["Fixture Show S01E08", "Fixture Show S01E09"] {
        assert_eq!(schedule.unaired(title, today), None);
    }
}

#[tokio::test]
async fn slow_trickle_optional_schedule_hits_five_second_total_deadline() {
    use std::time::{Duration, Instant};

    let s = Server::start(Router::new().fallback(|| async {
        let stream = futures_util::stream::unfold(0usize, |step| async move {
            if step == 0 {
                Some((Ok::<_, std::convert::Infallible>(b"{\"name\":".to_vec()), 1))
            } else {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Some((Ok(b" ".to_vec()), step + 1))
            }
        });
        axum::body::Body::from_stream(stream).into_response()
    }))
    .await;
    let started = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(8),
        fetch_optional_schedule(&s.url, "Fixture Show"),
    )
    .await
    .expect("optional TVmaze lookup exceeded 5s total deadline");
    assert_eq!(result.unwrap_err(), AirdatesError::CannotReach("Timeout"));
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "elapsed {:?} should stay near the 5s total deadline",
        started.elapsed()
    );
}
