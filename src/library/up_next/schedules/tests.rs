use std::net::SocketAddr;
use std::sync::Mutex;

use axum::extract::{ConnectInfo, Request};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{Json, Router};
use serde_json::json;

use super::*;
use crate::airdates::{SCHEDULE_CACHE_TTL, ScheduleCache};

#[tokio::test]
async fn cancellation_during_retry_keeps_only_confirmed_answers_and_reuses_the_pool() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let handler = move |ConnectInfo(peer): ConnectInfo<SocketAddr>, request: Request| {
        let uri = request.uri().to_string();
        let private = ["x-api-key", "authorization", "cookie"]
            .iter()
            .any(|header| request.headers().contains_key(*header));
        seen.lock().unwrap().push((peer, private));
        async move {
            match uri.as_str() {
                "/search/shows?q=Alpha" => {
                    Json(json!([{"show":{"name":"Alpha","id":1}}])).into_response()
                }
                "/shows/1?embed=episodes" => {
                    Json(json!({"name":"Alpha","_embedded":{"episodes":[]}})).into_response()
                }
                "/search/shows?q=Missing" => Json(json!([])).into_response(),
                "/search/shows?q=Broken" => StatusCode::BAD_GATEWAY.into_response(),
                "/search/shows?q=Limited" => {
                    (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "90")]).into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let router = Router::new().fallback(handler);
    tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.json");
    let schedules = Schedules::new(url.clone(), Some(path.clone()));
    let first = schedules
        .check(
            vec![(0, "Alpha".into())],
            CancellationToken::new(),
            |_, _| {},
        )
        .await;
    assert_eq!(first, Completion::Complete);
    let rows = ["Missing", "Broken", "Limited", "Never"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| (i + 1, name.to_owned()))
        .collect();
    let cancel = CancellationToken::new();
    let check = schedules.check(rows, cancel.clone(), |n, progress| match progress {
        Progress::Waiting { attempt, max, wait } => {
            assert_eq!((n, attempt, max, wait.as_secs()), (3, 1, 3, 30));
            cancel.cancel();
        }
        Progress::Checked { row, result } => {
            assert_eq!(row, n);
            assert!(matches!(
                (n, result),
                (1, Ok(None)) | (2, Err(AirdatesError::Http(StatusCode::BAD_GATEWAY)))
            ));
        }
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), check)
            .await
            .expect("cancellation must interrupt the 30-second wait"),
        Completion::Cancelled
    );
    let seen = requests.lock().unwrap();
    assert_eq!(seen.len(), 5, "no retry or later show after cancellation");
    assert!(seen.iter().all(|(_, private)| !private));
    assert_eq!(seen[0].0, seen[1].0, "reuse for details");
    assert_eq!(seen[1].0, seen[2].0, "reuse across checks");
    assert_eq!(seen[2].0, seen[3].0, "reuse across shows");
    let now = UtcDateTime::now();
    let cache = ScheduleCache::load(&path, now, SCHEDULE_CACHE_TTL);
    let hit = |name| cache.get(&url, true, name, now, SCHEDULE_CACHE_TTL);
    assert_eq!(hit("Alpha").flatten().unwrap().name(), "Alpha");
    assert!(matches!(hit("Missing"), Some(None)));
    for name in ["Broken", "Limited", "Never"] {
        assert!(hit(name).is_none(), "unexpected cached {name}");
    }
}
