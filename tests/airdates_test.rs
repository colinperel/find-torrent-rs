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
use find_torrent::airdates::{AirdatesError, fetch_schedule};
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
        &BTreeSet::from([
            (0, 1),
            (1, 1),
            (1, 2),
            (1, 3),
            (1, 4),
            (1, 5),
            (1, 6),
            (1, 8)
        ])
    );
    for (ep, d) in [
        ((0, 1), 3),
        ((1, 1), 3),
        ((1, 2), 3),
        ((1, 3), 6),
        ((1, 4), 7),
        // Python's date.fromisoformat ignores bytes after a complete date.
        ((1, 8), 10),
    ] {
        assert_eq!(
            s.airdates().get(&ep),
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
