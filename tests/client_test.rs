//! HTTP client behavior against real loopback servers with fake keys.

use std::collections::BTreeSet;
use std::future::Future;
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use trova::client::*;
use trova::json_listing::JsonRow;
use trova::models::{IndexerRef, Release, nonnegative_int, plan_grabs};
use trova::search::SearchSession;
use url::Url;

const KEY: &str = "fake-test-key";
const SECRET: &str = "https://tracker.invalid/FAKE_PATH?passkey=FAKE_TRACKER_SECRET";
/// Generous bound for operations that must finish "promptly".
const PROMPT: Duration = Duration::from_secs(10);

async fn loopback() -> (TcpListener, Url) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, Url::parse(&format!("http://{address}/")).unwrap())
}

async fn serve(router: Router) -> Url {
    let (listener, url) = loopback().await;
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

/// A server whose every connection is handled by `handle`, for wire-level faults.
async fn raw_server<F, Fut>(handle: F) -> Url
where
    F: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (listener, url) = loopback().await;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(handle(stream));
        }
    });
    url
}

/// One request's head and body, or `None` once the peer closes.
async fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            let mut body = buffer[end + 4..].to_vec();
            while body.len() < length {
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    return None;
                }
                body.extend_from_slice(&chunk[..n]);
            }
            return Some((head, body));
        }
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
}

fn origin(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_owned()
}

fn client(url: &Url) -> ProwlarrClient {
    ProwlarrClient::new(url, KEY).unwrap()
}

fn indexer(id: u64, name: &str) -> IndexerRef {
    IndexerRef {
        indexer_id: id.into(),
        name: name.into(),
        enabled: true,
    }
}

fn row(title: &str, indexer_id: u64) -> Value {
    json!({"title": title, "guid": format!("guid-{title}"), "indexerId": indexer_id, "protocol": "torrent"})
}

fn release(guid: &str) -> Release {
    Release::from_payload(&json!({"title": "Fictional", "guid": guid, "indexerId": 2})).unwrap()
}

fn request(query: &str) -> SearchRequest {
    SearchRequest {
        query: query.into(),
        limit: 10.into(),
        ..SearchRequest::default()
    }
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn assert_scrubbed(message: &str) {
    assert!(
        !message.contains("FAKE_")
            && !message.contains("tracker.invalid")
            && !message.contains(KEY),
        "{message}"
    );
}

/// The `indexerIds` value of a raw query string.
fn indexer_id(query: &str) -> u64 {
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "indexerIds")
        .map(|(_, v)| v.parse().unwrap())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_carry_the_exact_shape_and_a_per_request_key() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let record = move |label: &'static str| {
        let log = log.clone();
        move |RawQuery(query): RawQuery, headers: HeaderMap| async move {
            let header = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_owned());
            log.lock().unwrap().push((
                label,
                query,
                header("x-api-key"),
                header("accept"),
                header("accept-encoding"),
            ));
            let body = match label {
                "search" => json!([row("Fictional", 3)]),
                _ => json!([{"id": 3, "name": "YTS", "enable": true}]),
            };
            axum::Json(body)
        }
    };
    let url = serve(
        Router::new()
            .route("/intake/api/v1/search", get(record("search")))
            .route("/intake/api/v1/indexer", get(record("indexer"))),
    )
    .await;
    // A URL base without a trailing slash still prefixes every endpoint.
    let prowlarr = client(&url.join("intake").unwrap());
    let found = prowlarr
        .search(
            "a b&c",
            &7.into(),
            &[3.into()],
            &[2000.into(), 5000.into()],
            None,
        )
        .await
        .unwrap();
    assert_eq!(found.rows[0].title, "Fictional");
    assert_eq!(
        prowlarr.indexers(None).await.unwrap().rows,
        [indexer(3, "YTS")]
    );
    let browse = prowlarr
        .search("", &400.into(), &[], &[], None)
        .await
        .unwrap();
    assert_eq!(browse.rows.len(), 1);

    let key = Some(KEY.to_owned());
    let json = Some("application/json".to_owned());
    let gzip = Some("gzip".to_owned());
    assert_eq!(
        *seen.lock().unwrap(),
        [
            (
                "search",
                Some("query=a+b%26c&type=search&limit=7&indexerIds=3&categories=2000&categories=5000".into()),
                key.clone(),
                json.clone(),
                gzip.clone(),
            ),
            ("indexer", None, key.clone(), json.clone(), gzip.clone()),
            ("search", Some("query=&type=search&limit=400".into()), key, json, gzip),
        ]
    );
    assert!(!format!("{prowlarr:?}").contains(KEY));
}

#[tokio::test]
async fn restricted_search_rejects_cross_indexer_targets_but_keeps_missing_ids_for_display() {
    let url = serve(Router::new().route(
        "/api/v1/search",
        get(|| async {
            axum::Json(json!([row("Other", 2), row("Requested", 1), {"title": "No ID"}, null]))
        }),
    ))
    .await;
    let client = client(&url);
    let merged = search_all(&client, &[indexer(1, "Alpha")], &request("q"))
        .await
        .unwrap();
    assert_eq!(merged.skipped_releases(), 2);
    assert_eq!(
        merged
            .releases()
            .map(|r| (r.title.as_str(), r.can_grab()))
            .collect::<Vec<_>>(),
        [("Requested", true), ("No ID", false)]
    );
    let all = client
        .search("q", &10.into(), &[], &[], None)
        .await
        .unwrap();
    assert_eq!(all.rows.len(), 3);
    assert_eq!(all.skipped, 1);

    let url = serve(Router::new().route(
        "/api/v1/search",
        get(|| async { axum::Json(json!([row("Other", 2)])) }),
    ))
    .await;
    let result = self::client(&url)
        .search("q", &10.into(), &[1.into()], &[], None)
        .await;
    let error = result.unwrap_err();
    assert_eq!(error.kind, ProviderFailure::InvalidData);
    assert!(error.to_string().contains("no valid release rows"));
}

#[tokio::test]
async fn wide_indexer_ids_and_release_counts_survive_get_json_and_grab() {
    const WIDE: &str = "340282366920938463463374607431768211457";
    const NEXT: &str = "340282366920938463463374607431768211458";
    const SPOOF: &str = r#"{"\u0024serde_json::private::Number":"77"}"#;
    let query_log = Arc::new(Mutex::new(Vec::new()));
    let posts = Arc::new(Mutex::new(Vec::new()));
    let indexers = get(|| async {
        format!(
            r#"[{{"id":{WIDE},"name":"Valid","enable":true}},{{"id":{SPOOF},"name":"Invalid","enable":true}}]"#
        )
    });
    let query_log_for_server = query_log.clone();
    let search = get(move |RawQuery(query): RawQuery| async move {
        query_log_for_server.lock().unwrap().push(query.unwrap());
        let mut rows = vec![
            format!(
                r#"{{"title":"Exact","guid":"sample","indexerId":{WIDE},"seeders":{WIDE},"size":{NEXT},"files":{NEXT},"leechers":{WIDE}}}"#
            ),
            format!(r#"{{"title":"Exact","guid":"sample","indexerId":{NEXT}}}"#),
        ];
        for token in ["5.0", "5e0", "1e309", "true", "-5", r#""5""#, SPOOF] {
            rows.push(format!(r#"{{"title":"Malformed counts","guid":"sample","indexerId":{token},"seeders":{token},"size":{token},"files":{token},"leechers":{token}}}"#));
        }
        rows.push(r#"{"title":"Zero counts","indexerId":-0,"seeders":-0,"size":0,"files":0,"leechers":0}"#.into());
        format!("[{}]", rows.join(","))
    });
    let posts_for_server = posts.clone();
    let grab = post(move |body: Bytes| async move {
        posts_for_server.lock().unwrap().push(body);
        StatusCode::NO_CONTENT
    });
    let url = serve(
        Router::new()
            .route("/api/v1/indexer", indexers)
            .route("/api/v1/search", search.merge(grab)),
    )
    .await;
    let prowlarr = client(&url);
    let discovery = prowlarr.indexers(None).await.unwrap();
    assert_eq!(discovery.skipped, 1);
    assert_eq!(discovery.rows[0].indexer_id.to_string(), WIDE);
    let next = nonnegative_int(NEXT).unwrap();
    let ids = [discovery.rows[0].indexer_id.clone(), next.clone()];
    let found = prowlarr
        .search("synthetic", &next, &ids, &[next.clone(), 5000.into()], None)
        .await
        .unwrap();
    let rows = &found.rows;
    assert_eq!(
        *query_log.lock().unwrap(),
        [format!(
            "query=synthetic&type=search&limit={NEXT}&indexerIds={WIDE}&indexerIds={NEXT}&categories={NEXT}&categories=5000"
        )]
    );
    assert_eq!(rows.len(), 10);
    let exact = &rows[0];
    assert_eq!(exact.leechers.as_ref().unwrap().to_string(), WIDE);
    assert_eq!(exact.files.as_ref(), Some(&next));
    let projection = serde_json::to_value(JsonRow::new(1, exact, None, None)).unwrap();
    assert_eq!(projection["seeders"].as_number().unwrap().as_str(), WIDE);
    assert_eq!(projection["size"].as_number().unwrap().as_str(), NEXT);
    assert_eq!(projection["canGrab"], true);
    for row in &rows[2..9] {
        assert_eq!(
            (&row.seeders, &row.size_bytes, &row.leechers, &row.files),
            (&None, &None, &None, &None)
        );
        assert!(!row.can_grab());
    }
    assert_eq!(rows[9].seeders, Some(0.into()));
    assert_eq!(rows[9].leechers, Some(0.into()));
    assert!(
        rows[9].size_bytes.is_none() && rows[9].files.is_none() && rows[9].indexer_id.is_none()
    );
    assert!(exact.content_key() != rows[1].content_key());
    let plan = plan_grabs([(0, exact), (1, &rows[1]), (2, exact)]);
    assert_eq!(plan.send, [0, 1]);
    assert_eq!(plan.shared, [(2, 0)]);
    for i in plan.send {
        prowlarr.grab(&rows[i]).await.unwrap();
    }
    let posted = posts
        .lock()
        .unwrap()
        .iter()
        .map(|body| serde_json::from_slice::<Value>(body).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(posted.len(), 2);
    for (post, id) in posted.iter().zip([WIDE, NEXT]) {
        assert_eq!(post["indexerId"].as_number().unwrap().as_str(), id);
        assert_eq!(post["guid"], "sample");
        assert_eq!(post.as_object().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn json_integer_digit_limit_applies_even_to_discarded_fields() {
    let search = get(|RawQuery(query): RawQuery| async move {
        let digits = if query.unwrap().contains("query=within") {
            4300
        } else {
            4301
        };
        let huge = "9".repeat(digits);
        format!(
            r#"[{{"title":"Fixture","seeders":{},"ignored":{{"nested":[-{huge}]}},"ignored":null}}]"#,
            if digits == 4300 { huge.as_str() } else { "5" }
        )
    });
    let url = serve(Router::new().route("/api/v1/search", search)).await;
    let prowlarr = client(&url);
    let valid = prowlarr
        .search("within", &1.into(), &[], &[], None)
        .await
        .unwrap();
    let projected = serde_json::to_value(JsonRow::new(1, &valid.rows[0], None, None)).unwrap();
    assert_eq!(
        projected["seeders"].as_number().unwrap().as_str(),
        "9".repeat(4300)
    );
    let denied = prowlarr
        .search("excess", &1.into(), &[], &[], None)
        .await
        .unwrap_err();
    assert_eq!(
        denied.to_string(),
        "Prowlarr returned invalid JSON while searching"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_cannot_be_a_header_is_refused_without_echoing_it() {
    let error = ProwlarrClient::new(&Url::parse("http://127.0.0.1:9/").unwrap(), "fake-key-é\n")
        .unwrap_err();
    assert!(
        error.contains("ASCII") && !error.contains("fake-key"),
        "{error}"
    );
}

#[test]
fn urls_no_request_should_be_built_from_are_refused_without_echoing_them() {
    for raw in [
        "http://fake-user:FAKE_SECRET@127.0.0.1:9696/",
        "http://127.0.0.1:9696/?apikey=FAKE_SECRET",
        "http://127.0.0.1:9696/#FAKE_SECRET",
        "ftp://127.0.0.1/FAKE_SECRET",
    ] {
        let error = ProwlarrClient::new(&Url::parse(raw).unwrap(), KEY).unwrap_err();
        assert_eq!(
            error,
            "the Prowlarr URL must be an http or https address without credentials, a query, or a fragment",
            "{raw}"
        );
    }
    let prowlarr = client(&Url::parse("https://prowlarr.example.invalid/FAKE_BASE").unwrap());
    let debug = format!("{prowlarr:?}");
    assert!(
        debug.contains("https://prowlarr.example.invalid"),
        "{debug}"
    );
    assert!(
        !debug.contains("FAKE_BASE") && !debug.contains(KEY),
        "{debug}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn grab_posts_the_exact_target_and_never_reads_the_acknowledgment_body() {
    let posts = Arc::new(Mutex::new(Vec::new()));
    let log = posts.clone();
    let url = raw_server(move |mut stream| {
        let log = log.clone();
        async move {
            let (head, body) = read_request(&mut stream).await.unwrap();
            log.lock().unwrap().push((head, body));
            // Promise a body that never arrives: the grab must not wait for it.
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\n{")
                .await;
            std::future::pending::<()>().await;
        }
    })
    .await;
    let guid = "https://tracker.invalid/download?passkey=fixture";
    tokio::time::timeout(PROMPT, client(&url).grab(&release(guid)))
        .await
        .expect("grab waited for an unused body")
        .unwrap();
    let posts = posts.lock().unwrap();
    let [(head, body)] = posts.as_slice() else {
        panic!("expected one POST, got {}", posts.len())
    };
    assert!(head.starts_with("POST /api/v1/search HTTP/1.1"), "{head}");
    assert!(
        head.to_ascii_lowercase()
            .contains(&format!("x-api-key: {KEY}"))
    );
    assert_eq!(
        serde_json::from_slice::<Value>(body).unwrap(),
        json!({"guid": guid, "indexerId": 2})
    );
}

#[tokio::test]
async fn grab_error_statuses_do_not_wait_for_an_unavailable_body() {
    for (status, outcome, expected) in [
        (
            "400 Bad Request",
            GrabOutcome::Rejected,
            "rejected the grab (HTTP 400)",
        ),
        (
            "502 Bad Gateway",
            GrabOutcome::Unknown,
            "HTTP 502 while grabbing",
        ),
    ] {
        let (listener, url) = loopback().await;
        let prowlarr = client(&url);
        let target = release(SECRET);
        let head = format!("HTTP/1.1 {status}\r\nContent-Length: 1024\r\n\r\n");
        let (error, ()) = tokio::time::timeout(PROMPT, async {
            tokio::join!(prowlarr.grab(&target), held_open(listener, &head, &[]))
        })
        .await
        .expect("grab waited for an unused error body or did not abandon it");
        let error = error.unwrap_err();
        assert_eq!(error.outcome, outcome, "{status}");
        assert!(error.message.contains(expected), "{}", error.message);
        assert_eq!(
            error
                .message
                .contains("check Prowlarr history before retrying"),
            outcome == GrabOutcome::Unknown,
        );
        assert_scrubbed(&error.message);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn grab_failures_follow_the_status_taxonomy_without_upstream_text() {
    let followed = Arc::new(AtomicUsize::new(0));
    let hits = followed.clone();
    let elsewhere = serve(Router::new().fallback(move || {
        hits.fetch_add(1, Ordering::SeqCst);
        async { "followed" }
    }))
    .await;
    let target = elsewhere
        .join("FAKE_PATH?passkey=FAKE_TRACKER_SECRET")
        .unwrap();
    let url = serve(Router::new().route(
        "/api/v1/search",
        post(move |body: axum::Json<Value>| {
            let target = target.to_string();
            async move {
                let code: u16 = body["guid"].as_str().unwrap().parse().unwrap();
                let status = StatusCode::from_u16(code).unwrap();
                (status, [(header::LOCATION, target)], SECRET).into_response()
            }
        }),
    ))
    .await;
    let prowlarr = client(&url);
    let unknown = "grab outcome is unknown; check Prowlarr history before retrying";
    for (code, outcome, expected) in [
        (
            "400",
            GrabOutcome::Rejected,
            "Prowlarr rejected the grab (HTTP 400); also verify that Prowlarr has an enabled Download Client",
        ),
        (
            "401",
            GrabOutcome::Rejected,
            "Prowlarr rejected the grab (HTTP 401); check the Prowlarr API key",
        ),
        (
            "404",
            GrabOutcome::Rejected,
            "Prowlarr rejected the grab (HTTP 404); the cached search result has likely expired — run the search again and re-grab",
        ),
        (
            "408",
            GrabOutcome::Unknown,
            "Prowlarr returned HTTP 408 while grabbing a release; grab outcome is unknown; check Prowlarr history before retrying",
        ),
        (
            "500",
            GrabOutcome::Unknown,
            "Prowlarr returned HTTP 500 while grabbing a release; also verify that Prowlarr has an enabled Download Client; grab outcome is unknown; check Prowlarr history before retrying",
        ),
        (
            "502",
            GrabOutcome::Unknown,
            "Prowlarr returned HTTP 502 while grabbing a release; grab outcome is unknown; check Prowlarr history before retrying",
        ),
        (
            "302",
            GrabOutcome::Unknown,
            "Prowlarr redirected (HTTP 302) while grabbing a release; redirects are never followed because the API key rides on every request — point PROWLARR_URL at the final scheme, host, and URL base instead; grab outcome is unknown; check Prowlarr history before retrying",
        ),
    ] {
        let error = prowlarr.grab(&release(code)).await.unwrap_err();
        assert_eq!(error.outcome, outcome, "{code}");
        assert_eq!(error.message, expected, "{code}");
        assert_eq!(
            error.message.contains(unknown),
            outcome == GrabOutcome::Unknown
        );
        assert_scrubbed(&error.message);
    }
    assert_eq!(
        followed.load(Ordering::SeqCst),
        0,
        "a redirect was followed"
    );

    let ungrabbable = Release::from_payload(&json!({"title": "No target"})).unwrap();
    let error = prowlarr.grab(&ungrabbable).await.unwrap_err();
    assert_eq!(error.outcome, GrabOutcome::NotSent);
}

#[tokio::test(flavor = "multi_thread")]
async fn search_failures_are_scrubbed_and_redirects_are_not_followed() {
    let followed = Arc::new(AtomicUsize::new(0));
    let hits = followed.clone();
    let elsewhere = serve(Router::new().fallback(move || {
        hits.fetch_add(1, Ordering::SeqCst);
        async { "[]" }
    }))
    .await;
    let target = elsewhere
        .join("FAKE_PATH?passkey=FAKE_TRACKER_SECRET")
        .unwrap();
    let url = serve(Router::new().route(
        "/api/v1/search",
        get(move |RawQuery(query): RawQuery| {
            let target = target.to_string();
            async move {
                let query = query.unwrap_or_default();
                let mode = query
                    .split('&')
                    .next()
                    .unwrap()
                    .trim_start_matches("query=");
                let body = json!({"message": SECRET}).to_string();
                match mode {
                    "http" => (StatusCode::INTERNAL_SERVER_ERROR, body).into_response(),
                    "auth" => (StatusCode::UNAUTHORIZED, body).into_response(),
                    "missing" => (StatusCode::NOT_FOUND, body).into_response(),
                    "redirect" => {
                        (StatusCode::FOUND, [(header::LOCATION, target)], body).into_response()
                    }
                    "json" => SECRET.into_response(),
                    _ => body.into_response(),
                }
            }
        }),
    ))
    .await;
    let prowlarr = client(&url);
    for (mode, expected) in [
        ("http", "Prowlarr returned HTTP 500 while searching"),
        (
            "auth",
            "Prowlarr returned HTTP 401 while searching; check the Prowlarr API key",
        ),
        (
            "missing",
            "Prowlarr returned HTTP 404 while searching; check PROWLARR_URL and Prowlarr’s URL base",
        ),
        (
            "redirect",
            "Prowlarr redirected (HTTP 302) while searching; redirects are never followed because the API key rides on every request — point PROWLARR_URL at the final scheme, host, and URL base instead",
        ),
        ("json", "Prowlarr returned invalid JSON while searching"),
        (
            "envelope",
            "unexpected search response: expected a JSON list",
        ),
    ] {
        let error = prowlarr
            .search(mode, &10.into(), &[], &[], None)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), expected, "{mode}");
        assert_scrubbed(&error.to_string());
    }
    assert_eq!(
        followed.load(Ordering::SeqCst),
        0,
        "a redirect was followed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_connections_are_definitely_unsent() {
    // A just-released loopback port refuses connections.
    let address = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    // Diagnostics show the origin, never the configured URL base.
    let url = Url::parse(&format!("http://{address}/FAKE_PATH/")).unwrap();
    let prowlarr = client(&url);

    let error = prowlarr.grab(&release("guid")).await.unwrap_err();
    assert_eq!(error.outcome, GrabOutcome::NotSent);
    assert_eq!(
        error.message,
        "could not connect to Prowlarr (ConnectError); grab was not sent"
    );
    let error = prowlarr.indexers(None).await.unwrap_err();
    assert_eq!(
        error,
        format!("cannot reach Prowlarr at http://{address} (ConnectError)")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_may_have_been_sent_is_never_replayed() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    let url = raw_server(move |mut stream| {
        let log = log.clone();
        async move {
            // Serve the listing on a kept-alive connection, then drop each
            // later request after reading it, before any reply.
            while let Some((head, _)) = read_request(&mut stream).await {
                let line = head.lines().next().unwrap().to_owned();
                log.lock().unwrap().push(line.clone());
                if !line.starts_with("GET /api/v1/indexer") {
                    return;
                }
                let body = br#"[{"id":1,"name":"YTS","enable":true}]"#;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(body).await.unwrap();
            }
        }
    })
    .await;
    let prowlarr = client(&url);
    prowlarr.indexers(None).await.unwrap();

    // The POST goes out on the pooled connection, which then closes unanswered.
    let error = prowlarr.grab(&release("guid")).await.unwrap_err();
    assert_eq!(error.outcome, GrabOutcome::Unknown);
    assert!(
        error
            .message
            .starts_with("no Prowlarr grab acknowledgment (")
            && error
                .message
                .ends_with("); grab outcome is unknown; check Prowlarr history before retrying"),
        "{}",
        error.message
    );
    let error = prowlarr
        .search("lost", &10.into(), &[], &[], None)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with(&format!("cannot reach Prowlarr at {} (", origin(&url))),
        "{error}"
    );

    let requests = requests.lock().unwrap();
    let count = |prefix: &str| requests.iter().filter(|l| l.starts_with(prefix)).count();
    assert_eq!(count("POST /api/v1/search"), 1, "{requests:?}");
    assert_eq!(count("GET /api/v1/search"), 1, "{requests:?}");
}

#[tokio::test]
async fn search_times_out_and_closes_on_stalled_headers_or_body() {
    for (head, body) in [
        ("HTTP/1.1 200 OK\r\n", &b""[..]),
        ("HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n", &b"["[..]),
    ] {
        let (listener, url) = loopback().await;
        let prowlarr = client(&url);
        let (result, ()) = tokio::time::timeout(PROMPT, async {
            let limit = 10.into();
            tokio::join!(
                prowlarr.search(
                    "stalled",
                    &limit,
                    &[],
                    &[],
                    Some(Duration::from_millis(300))
                ),
                held_open(listener, head, body),
            )
        })
        .await
        .expect("search did not time out and abandon the stalled response");
        assert_eq!(
            result.unwrap_err().to_string(),
            format!("cannot reach Prowlarr at {} (Timeout)", origin(&url))
        );
    }
}

#[tokio::test]
async fn discovery_classifies_timeouts_before_and_during_the_body() {
    for head in [
        "HTTP/1.1 200 OK\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n[",
    ] {
        let (listener, url) = loopback().await;
        let prowlarr = client(&url);
        let (result, ()) = tokio::time::timeout(PROMPT, async {
            tokio::join!(
                prowlarr.enabled_indexers(Some(Duration::from_millis(300))),
                held_open(listener, head, &[]),
            )
        })
        .await
        .expect("discovery did not abandon the stalled response");
        assert_eq!(result.unwrap_err().kind, ProviderFailure::Timeout);
    }
}

/// Send a piece immediately, then a piece at each interval. The last piece
/// arrives beyond the read budget, but no gap between pieces exceeds it.
async fn trickle_body(mut stream: TcpStream, body: &[u8], step: Duration) {
    stream.set_nodelay(true).unwrap();
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
    stream.write_all(head.as_bytes()).await.unwrap();
    for (i, chunk) in body.chunks(body.len() / 6).enumerate() {
        if i != 0 {
            tokio::time::sleep(step).await;
        }
        if stream.write_all(chunk).await.is_err() {
            return; // A client that times out early can close between pieces.
        }
    }
}

#[tokio::test]
async fn search_and_discovery_accept_bodies_that_keep_making_progress() {
    let url = raw_server(|mut stream| async move {
        let (head, _) = read_request(&mut stream).await.unwrap();
        let body = if head.starts_with("GET /api/v1/indexer ") {
            json!([{"id": 3, "name": "YTS", "enable": true}])
        } else {
            json!([row("Fictional", 3)])
        };
        trickle_body(
            stream,
            body.to_string().as_bytes(),
            Duration::from_millis(125),
        )
        .await;
    })
    .await;
    let prowlarr = client(&url);
    let budget = Some(Duration::from_millis(500));
    let limit = 10.into();
    let (result, targets) = tokio::time::timeout(PROMPT, async {
        tokio::join!(
            prowlarr.search("trickle", &limit, &[], &[], budget),
            search_targets(&prowlarr, None, budget),
        )
    })
    .await
    .expect("trickling responses never completed");
    assert_eq!(result.unwrap().rows[0].title, "Fictional");
    assert_eq!(targets.unwrap().rows, [indexer(3, "YTS")]);
}

#[tokio::test]
async fn a_stream_of_progress_cannot_hold_an_indexer_slot_indefinitely() {
    // Valid JSON in 30 parts. Each gap fits the idle budget, but the
    // complete response takes much longer than an ordinary slow transfer.
    let url = raw_server(|mut stream| async move {
        read_request(&mut stream).await.unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 30\r\n\r\n[")
            .await
            .unwrap();
        for _ in 0..28 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if stream.write_all(b" ").await.is_err() {
                return;
            }
        }
        let _ = stream.write_all(b"]").await;
    })
    .await;
    let result = client(&url)
        .search(
            "trickle",
            &10.into(),
            &[],
            &[],
            Some(Duration::from_millis(400)),
        )
        .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        format!("cannot reach Prowlarr at {} (Timeout)", origin(&url))
    );
}

#[tokio::test]
async fn timeout_overrides_reuse_the_connection_from_discovery_and_search() {
    let next_id = AtomicUsize::new(1);
    let url = raw_server(move |mut stream| {
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        async move {
            while let Some((head, _)) = read_request(&mut stream).await {
                let body = if head.starts_with("GET /api/v1/indexer ") {
                    json!([{"id": id, "name": "YTS", "enable": true}])
                } else {
                    json!([row(&id.to_string(), 1)])
                }
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        }
    })
    .await;
    let prowlarr = client(&url);
    let discovery = Some(Duration::from_secs(5));
    tokio::time::timeout(PROMPT, async {
        let first = search_targets(&prowlarr, None, discovery).await.unwrap();
        let id = &first.rows[0].indexer_id;
        for budget in [
            None,
            Some(Duration::from_secs(1)),
            Some(REQUEST_TIMEOUT * 2),
        ] {
            let result = prowlarr
                .search("reuse", &10.into(), &[], &[], budget)
                .await
                .unwrap();
            assert_eq!(result.rows[0].title, id.to_string());
        }
        let again = search_targets(&prowlarr, None, discovery).await.unwrap();
        assert_eq!(&again.rows[0].indexer_id, id);
    })
    .await
    .expect("discovery and search did not complete promptly");
}

#[tokio::test]
async fn tvmaze_accepts_a_schedule_that_keeps_making_progress() {
    let url = raw_server(|mut stream| async move {
        let (head, _) = read_request(&mut stream).await.unwrap();
        assert!(head.starts_with("GET /singlesearch/shows?"));
        assert!(!head.to_ascii_lowercase().contains("x-api-key"));
        trickle_body(
            stream,
            br#"{"name":"Fixture Show","_embedded":{"episodes":[]}}"#,
            Duration::from_millis(1100),
        )
        .await;
    })
    .await;
    let schedule = tokio::time::timeout(
        PROMPT,
        trova::airdates::fetch_schedule(url.as_str(), "Fixture Show", false),
    )
    .await
    .expect("trickling schedule never completed")
    .unwrap()
    .unwrap();
    assert_eq!(schedule.name(), "Fixture Show");
}

/// Send an incomplete response and keep the server side open until the client closes.
async fn held_open(listener: TcpListener, head: &str, body: &[u8]) {
    let (mut stream, _) = listener.accept().await.unwrap();
    read_request(&mut stream).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    assert_peer_closed(&mut stream).await;
}

async fn assert_peer_closed(stream: &mut TcpStream) {
    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0, "expected peer EOF");
}

#[tokio::test]
async fn chunked_bodies_are_abandoned_at_the_wire_and_decoded_caps() {
    let limit = "Prowlarr response exceeds the 8,388,608-byte limit while searching";
    let plain = vec![b' '; MAX_JSON_RESPONSE_BYTES + 1];
    let bomb = gzip(&plain);
    assert!(bomb.len() < MAX_JSON_RESPONSE_BYTES / 100);

    for (encoding, wire) in [("identity", plain), ("gzip", bomb)] {
        // No Content-Length, nor even the end of the first chunk. The gzip
        // member crosses the decoded limit well before the wire limit.
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            wire.len() + 10
        );
        let (listener, url) = loopback().await;
        let prowlarr = client(&url);
        let (result, ()) = tokio::time::timeout(PROMPT, async {
            let request_limit = 10.into();
            tokio::join!(
                prowlarr.search("big", &request_limit, &[], &[], None),
                held_open(listener, &head, &wire),
            )
        })
        .await
        .unwrap_or_else(|_| panic!("{encoding}: did not abandon the over-cap stream"));
        assert_eq!(result.unwrap_err().to_string(), limit, "{encoding}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn gzip_bodies_decode_across_members_and_reject_damage() {
    let rows = json!([row("Fictional", 1)]).to_string();
    let (first, second) = rows.split_at(5);
    let multi = [gzip(first.as_bytes()), gzip(second.as_bytes())].concat();
    let whole = gzip(rows.as_bytes());
    let truncated = whole[..whole.len() - 4].to_vec();
    let trailing = [whole.clone(), SECRET.as_bytes().to_vec()].concat();
    // Exactly at the cap is still within it.
    let mut at_cap = vec![b' '; MAX_JSON_RESPONSE_BYTES];
    at_cap[0] = b'[';
    at_cap[MAX_JSON_RESPONSE_BYTES - 1] = b']';
    let bodies = Arc::new(vec![
        ("multi", " GZip ", multi),
        ("truncated", "gzip", truncated),
        ("trailing", "gzip", trailing),
        ("empty", "gzip", Vec::new()),
        ("brotli", "br", rows.clone().into_bytes()),
        ("identity", "identity", rows.into_bytes()),
        ("at-cap", "gzip", gzip(&at_cap)),
    ]);
    let url = serve(Router::new().route(
        "/api/v1/search",
        get(move |RawQuery(query): RawQuery| {
            let bodies = bodies.clone();
            async move {
                let query = query.unwrap_or_default();
                let mode = query
                    .split('&')
                    .next()
                    .unwrap()
                    .trim_start_matches("query=");
                let (_, encoding, body) = bodies.iter().find(|(m, _, _)| *m == mode).unwrap();
                let response: Response = (
                    [(header::CONTENT_ENCODING, *encoding)],
                    Bytes::from(body.clone()),
                )
                    .into_response();
                response
            }
        }),
    ))
    .await;
    let prowlarr = client(&url);
    let limit = 10.into();
    let search = |mode: &'static str| prowlarr.search(mode, &limit, &[], &[], None);
    for mode in ["multi", "identity"] {
        assert_eq!(
            search(mode).await.unwrap().rows[0].title,
            "Fictional",
            "{mode}"
        );
    }
    assert!(search("at-cap").await.unwrap().rows.is_empty());
    for (mode, expected) in [
        (
            "truncated",
            "Prowlarr returned invalid gzip data while searching",
        ),
        (
            "trailing",
            "Prowlarr returned invalid gzip data while searching",
        ),
        (
            "empty",
            "Prowlarr returned invalid gzip data while searching",
        ),
        (
            "brotli",
            "Prowlarr returned unsupported content encoding while searching",
        ),
    ] {
        let error = search(mode).await.unwrap_err().to_string();
        assert_eq!(error, expected, "{mode}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn targets_resolve_enabled_indexers_by_folded_substring() {
    let url = serve(Router::new().route(
        "/{set}/api/v1/indexer",
        get(|Path(set): Path<String>| async move {
            axum::Json(match set.as_str() {
                "conflicts" => json!([
                    {"id": 3, "name": "Alias", "enable": true},
                    {"id": 1, "name": "Valid", "enable": true},
                    {"id": 3, "name": "Other", "enable": true},
                    {"id": 3, "name": "Alias", "enable": true},
                    {"id": 4, "name": "Off", "enable": false},
                    {"id": 4, "name": "Off", "enable": true},
                ]),
                "mixed" => json!([
                    {"id": 1, "name": "The Pirate Bay", "enable": true},
                    {"id": 2, "name": "YTS", "enable": true},
                    {"id": 3, "name": "NZBGeek", "enable": false},
                    {"name": "FAKE_TRACKER_SECRET"},
                ]),
                _ => json!([{"id": 3, "name": "NZBGeek", "enable": false}]),
            })
        }),
    ))
    .await;
    let conflicts = client(&url.join("conflicts/").unwrap());
    for filter in [None, Some("valid")] {
        let targets = search_targets(&conflicts, filter, None).await.unwrap();
        assert_eq!(targets.rows, [indexer(1, "Valid")]);
        assert_eq!(targets.skipped, 5);
    }
    for needle in ["alias", "other", "off"] {
        assert!(matches!(
            search_targets(&conflicts, Some(needle), None).await,
            Err(TargetError::NoMatch { skipped: 5, .. })
        ));
    }
    let mixed = client(&url.join("mixed/").unwrap());
    let all = search_targets(&mixed, None, None).await.unwrap();
    assert_eq!(all.rows, [indexer(1, "The Pirate Bay"), indexer(2, "YTS")]);
    assert_eq!(all.skipped, 1);
    let pirate = search_targets(&mixed, Some("pIRATE"), None).await.unwrap();
    assert_eq!(pirate.rows, [indexer(1, "The Pirate Bay")]);

    let unknown = search_targets(&mixed, Some("it's"), None)
        .await
        .unwrap_err();
    assert!(matches!(unknown, TargetError::NoMatch { skipped: 1, .. }));
    assert_eq!(
        unknown.to_string(),
        "no Prowlarr indexer name contains \"it's\"; available: NZBGeek, The Pirate Bay, YTS; skipped 1 invalid indexer row"
    );
    let disabled = search_targets(&mixed, Some("geek"), None)
        .await
        .unwrap_err();
    assert!(matches!(disabled, TargetError::Disabled { skipped: 1, .. }));
    assert_eq!(
        disabled.to_string(),
        "every indexer matching 'geek' is disabled in Prowlarr: NZBGeek; skipped 1 invalid indexer row"
    );
    let none = search_targets(&client(&url.join("disabled/").unwrap()), None, None)
        .await
        .unwrap_err();
    assert!(
        matches!(&none, TargetError::Prowlarr(error) if error.kind == ProviderFailure::NoEnabledIndexers)
    );
    assert_eq!(
        none.to_string(),
        "Prowlarr has no enabled indexers to search"
    );
}

/// A Prowlarr whose searches park until released, counting what arrives.
#[derive(Default)]
struct Fleet {
    started: AtomicUsize,
    in_flight: AtomicUsize,
    peak: AtomicUsize,
    gate: tokio::sync::Notify,
    open: std::sync::atomic::AtomicBool,
}

async fn fleet_server(fleet: Arc<Fleet>, park_until: usize, fast: u64) -> Url {
    serve(Router::new().route(
        "/api/v1/search",
        get(move |RawQuery(query): RawQuery| {
            let fleet = fleet.clone();
            async move {
                let id = indexer_id(&query.unwrap_or_default());
                fleet.started.fetch_add(1, Ordering::SeqCst);
                let now = fleet.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                fleet.peak.fetch_max(now, Ordering::SeqCst);
                if now >= park_until {
                    fleet.open.store(true, Ordering::SeqCst);
                    fleet.gate.notify_waiters();
                }
                if id != fast {
                    loop {
                        let opened = fleet.gate.notified();
                        if fleet.open.load(Ordering::SeqCst) {
                            break;
                        }
                        opened.await;
                    }
                }
                // Answer the first target last so arrival order differs.
                if id == 1 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                fleet.in_flight.fetch_sub(1, Ordering::SeqCst);
                axum::Json(json!([row(&format!("r{id}"), id)]))
            }
        }),
    ))
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn fan_out_reaches_but_never_exceeds_the_cap_and_merges_in_target_order() {
    let fleet = Arc::new(Fleet::default());
    let url = fleet_server(fleet.clone(), MAX_PARALLEL_SEARCHES, 0).await;
    let targets: Vec<_> = (1..=37).map(|id| indexer(id, &format!("ix{id}"))).collect();
    let merged = tokio::time::timeout(PROMPT, search_all(&client(&url), &targets, &request("q")))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fleet.peak.load(Ordering::SeqCst), 16);
    assert_eq!(fleet.started.load(Ordering::SeqCst), 37);
    assert!(merged.complete());
    let titles: Vec<_> = merged.releases().map(|r| r.title.clone()).collect();
    let expected: Vec<_> = (1..=37).map(|id| format!("r{id}")).collect();
    assert_eq!(titles, expected);
}

#[tokio::test]
async fn stalled_consumer_limits_unread_searches_and_can_cancel_a_full_queue() {
    let (started, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let url = serve(Router::new().route(
        "/api/v1/search",
        get(move || async move {
            started.send(()).unwrap();
            axum::Json(json!([{"title": "Fixture"}]))
        }),
    ))
    .await;
    let targets: Vec<_> = (1..=3 * MAX_PARALLEL_SEARCHES as u64)
        .map(|id| indexer(id, "Fixture"))
        .collect();
    let cancel = CancellationToken::new();
    let mut answers = search_each(&client(&url), &targets, &request("q"), &cancel);
    tokio::time::timeout(PROMPT, async {
        for _ in 0..MAX_PARALLEL_SEARCHES {
            requests.recv().await.unwrap();
        }
        // Already completed answers count against the same window as in-flight work.
        let quiet = Duration::from_millis(200);
        assert!(tokio::time::timeout(quiet, requests.recv()).await.is_err());
        assert_eq!(answers.next().await.unwrap().releases.len(), 1);
        requests.recv().await.unwrap();
        assert!(tokio::time::timeout(quiet, requests.recv()).await.is_err());
        cancel.cancel();
        assert!(answers.next().await.is_none());
        assert!(requests.try_recv().is_err());
    })
    .await
    .expect("a slow consumer blocked search progress or cancellation");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_already_cancelled_fan_out_sends_nothing() {
    let targets: Vec<_> = (1..=3).map(|id| indexer(id, &format!("ix{id}"))).collect();
    let fleet = Arc::new(Fleet::default());
    let url = fleet_server(fleet.clone(), usize::MAX, 0).await;
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let mut answers = search_each(&client(&url), &targets, &request("q"), &cancelled);
    assert!(answers.next().await.is_none());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fleet.started.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_or_dropped_fan_outs_stop_queued_work() {
    let targets: Vec<_> = (1..=37).map(|id| indexer(id, &format!("ix{id}"))).collect();
    for drop_stream in [false, true] {
        let fleet = Arc::new(Fleet::default());
        // Every target but 2 parks forever.
        let url = fleet_server(fleet.clone(), usize::MAX, 2).await;
        let generation = CancellationToken::new();
        let mut answers = search_each(&client(&url), &targets, &request("q"), &generation);
        let first = tokio::time::timeout(PROMPT, answers.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.indexer.indexer_id, 2.into());
        if drop_stream {
            drop(answers);
        } else {
            generation.cancel();
            let end = tokio::time::timeout(PROMPT, answers.next()).await;
            assert!(end.expect("cancel waited for parked requests").is_none());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        // One slot freed when the fast answer landed; nothing after that.
        let started = fleet.started.load(Ordering::SeqCst);
        assert!(started <= 16 + 1, "{started} started");
    }
}

#[tokio::test]
async fn cancellation_wakes_a_consumer_before_any_worker_answers() {
    let targets: Vec<_> = (1..=37).map(|id| indexer(id, &format!("ix{id}"))).collect();
    let (listener, url) = loopback().await;
    let prowlarr = client(&url);
    let cancel = CancellationToken::new();
    let mut answers = search_each(&prowlarr, &targets, &request("q"), &cancel);
    tokio::time::timeout(PROMPT, async {
        let end = answers.next();
        tokio::pin!(end);
        // Poll the consumer before accepting the final request. No worker can
        // answer: the fixture sends no response on any of these sockets.
        let (mut parked, requested) = tokio::select! {
            biased;
            _ = &mut end => panic!("consumer ended before cancellation"),
            ready = async {
                let mut parked = Vec::new();
                let mut requested = BTreeSet::new();
                for _ in 0..16 {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let (head, _) = read_request(&mut stream).await.unwrap();
                    let (_, query) = head.lines().next().unwrap().split_once('?').unwrap();
                    requested.insert(indexer_id(query.split_once(' ').unwrap().0));
                    parked.push(stream);
                }
                (parked, requested)
            } => ready,
        };
        assert_eq!(requested, (1..=16).collect());
        cancel.cancel();
        assert!(end.await.is_none(), "an answer escaped cancellation");
        for stream in &mut parked {
            assert_peer_closed(stream).await;
        }
        let extra = listener.into_std().unwrap().accept().unwrap_err();
        assert_eq!(extra.kind(), std::io::ErrorKind::WouldBlock, "{extra}");
    })
    .await
    .expect("workers did not park or cancellation did not close the fan-out promptly");
}

#[tokio::test]
async fn collected_search_preserves_discovery_and_per_indexer_evidence() {
    let url = serve(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async {
                    axum::Json(json!([
                        null,
                        {"id":1,"name":"Test A","enable":true},
                        {"id":2,"name":"Test B","enable":true}
                    ]))
                }),
            )
            .route(
                "/api/v1/search",
                get(|RawQuery(query): RawQuery| async move {
                    if indexer_id(&query.unwrap()) == 1 {
                        axum::Json(json!([row("One", 1), null])).into_response()
                    } else {
                        (StatusCode::FORBIDDEN, SECRET).into_response()
                    }
                }),
            ),
    )
    .await;
    let client = client(&url);
    let session = SearchSession::discover(&client, Some("test"), request("film"), None)
        .await
        .unwrap();
    assert_eq!(session.skipped_indexers(), 1);
    let found = session.collect().await.unwrap();
    assert_eq!(
        found.matched_indexers.unwrap(),
        [indexer(1, "Test A"), indexer(2, "Test B")]
    );
    assert_eq!(found.releases.len(), 1);
    assert_eq!(found.releases[0].title, "One");
    assert!(found.status.incomplete());
    assert_eq!(found.status.indexers.skipped_indexers, 1);
    assert_eq!(found.status.indexers.skipped_releases, 1);
    assert_eq!(found.status.indexers.failures.len(), 1);
    let failure = &found.status.indexers.failures[0];
    assert_eq!(failure.indexer.name, "Test B");
    assert_eq!(failure.error.kind, ProviderFailure::Authentication);
    assert_scrubbed(&failure.error.to_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_failures_keep_answers_and_total_failure_names_each_cause() {
    let url = serve(Router::new().route(
        "/api/v1/search",
        get(|RawQuery(query): RawQuery| async move {
            let query = query.unwrap_or_default();
            let id = indexer_id(&query);
            let mode = query
                .split('&')
                .next()
                .unwrap()
                .trim_start_matches("query=")
                .to_owned();
            match (mode.as_str(), id) {
                ("partial", 2) | ("shared", _) | ("distinct", 1) => {
                    (StatusCode::INTERNAL_SERVER_ERROR, SECRET).into_response()
                }
                ("distinct", _) => SECRET.into_response(),
                _ => axum::Json(json!([row(&format!("r{id}"), id), {"title": ""}])).into_response(),
            }
        }),
    ))
    .await;
    let prowlarr = client(&url);
    let targets = [indexer(1, "The Pirate Bay"), indexer(2, "YTS")];

    let merged = search_all(&prowlarr, &targets, &request("partial"))
        .await
        .unwrap();
    let titles: Vec<_> = merged.releases().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, ["r1"]);
    assert_eq!(merged.skipped_releases(), 1);
    let failures: Vec<_> = merged.failures().collect();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].indexer.name, "YTS");
    assert_eq!(failures[0].error.kind, ProviderFailure::Http(500));
    assert_eq!(
        failures[0].error.to_string(),
        "Prowlarr returned HTTP 500 while searching"
    );

    let shared = search_all(&prowlarr, &targets, &request("shared"))
        .await
        .unwrap_err();
    assert_eq!(shared.failures().len(), 2);
    assert_eq!(
        shared.to_string(),
        "Prowlarr returned HTTP 500 while searching"
    );
    let distinct = search_all(&prowlarr, &targets, &request("distinct"))
        .await
        .unwrap_err();
    assert_eq!(
        distinct
            .failures()
            .iter()
            .map(|f| f.error.kind)
            .collect::<Vec<_>>(),
        [ProviderFailure::Http(500), ProviderFailure::InvalidData]
    );
    assert_eq!(
        distinct.to_string(),
        "every indexer search failed: The Pirate Bay: Prowlarr returned HTTP 500 while searching; YTS: Prowlarr returned invalid JSON while searching"
    );
    assert_scrubbed(&distinct.to_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saturated_search_pool_times_out_without_starving_a_separate_grab_pool() {
    let parked = Arc::new(AtomicUsize::new(0));
    let count = parked.clone();
    let url = serve(
        Router::new()
            .route(
                "/api/v1/search",
                get(move || {
                    count.fetch_add(1, Ordering::SeqCst);
                    std::future::pending::<&'static str>()
                }),
            )
            .route("/api/v1/search", post(|| async { "{}" })),
    )
    .await;
    let searches = client(&url);
    let grabs = client(&url);
    let mut hung = tokio::task::JoinSet::new();
    for _ in 0..MAX_CONNECTIONS {
        let searches = searches.clone();
        hung.spawn(async move { searches.search("hang", &10.into(), &[], &[], None).await });
    }
    tokio::time::timeout(PROMPT, async {
        while parked.load(Ordering::SeqCst) < MAX_CONNECTIONS {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("searches never filled the pool");

    // A shorter per-request timeout also bounds the wait for a slot.
    let started = std::time::Instant::now();
    let short = searches
        .search(
            "short",
            &10.into(),
            &[],
            &[],
            Some(Duration::from_millis(200)),
        )
        .await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(
        short.unwrap_err().to_string(),
        format!("cannot reach Prowlarr at {} (PoolTimeout)", origin(&url))
    );

    let release = release("guid");
    let limit = 10.into();
    let (search, grab_same_pool, grab_own_pool) = tokio::join!(
        searches.search("more", &limit, &[], &[], None),
        searches.grab(&release),
        tokio::time::timeout(Duration::from_secs(2), grabs.grab(&release)),
    );
    assert_eq!(
        search.unwrap_err().to_string(),
        format!("cannot reach Prowlarr at {} (PoolTimeout)", origin(&url))
    );
    let error = grab_same_pool.unwrap_err();
    assert_eq!(error.outcome, GrabOutcome::NotSent);
    assert_eq!(
        error.message,
        "could not connect to Prowlarr (PoolTimeout); grab was not sent"
    );
    grab_own_pool.expect("the grab pool was starved").unwrap();
    assert_eq!(parked.load(Ordering::SeqCst), MAX_CONNECTIONS);
}

#[tokio::test]
async fn a_host_reuses_only_twenty_idle_connections() {
    // Each wave needs 21 distinct connections because no request is answered
    // until all 21 arrive. The server returns a stable ID per connection.
    let gate = Arc::new(tokio::sync::Barrier::new(21));
    let evicted = Arc::new(tokio::sync::Notify::new());
    let closed = evicted.clone();
    let next_id = AtomicUsize::new(0);
    let url = raw_server(move |mut stream| {
        let gate = gate.clone();
        let closed = closed.clone();
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        async move {
            let body = json!([row(&id.to_string(), 1)]).to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            while read_request(&mut stream).await.is_some() {
                gate.wait().await;
                stream.write_all(response.as_bytes()).await.unwrap();
            }
            closed.notify_one();
        }
    })
    .await;
    let prowlarr = client(&url);
    let wave = || async {
        let mut searches = tokio::task::JoinSet::new();
        for _ in 0..21 {
            let prowlarr = prowlarr.clone();
            searches.spawn(async move {
                prowlarr
                    .search("q", &10.into(), &[], &[], None)
                    .await
                    .unwrap()
                    .rows
                    .remove(0)
                    .title
            });
        }
        let mut ids = BTreeSet::new();
        while let Some(answer) = searches.join_next().await {
            assert!(ids.insert(answer.unwrap()));
        }
        ids
    };
    // Finish before normal 5 s idle expiry, so an idle timeout cannot stand
    // in for eviction. Observing the eviction also establishes pool readiness.
    tokio::time::timeout(Duration::from_secs(4), async {
        let first = wave().await;
        evicted.notified().await;
        let second = wave().await;
        assert_eq!(first.intersection(&second).count(), 20);
        assert_eq!(second.difference(&first).count(), 1);
    })
    .await
    .expect("idle-pool eviction and reuse did not complete before idle expiry");
}

const PROXY_CHILD: &str = "TROVA_TEST_PROXY_CHILD";

/// Environment proxies would carry the API key to a third party.
#[tokio::test(flavor = "multi_thread")]
async fn environment_proxies_are_ignored() {
    if std::env::var_os(PROXY_CHILD).is_some() {
        // In the child: the environment names a proxy; Prowlarr must still be
        // reached directly.
        let url = serve(Router::new().route(
            "/api/v1/indexer",
            get(|| async { axum::Json(json!([{"id": 1, "name": "YTS", "enable": true}])) }),
        ))
        .await;
        tokio::time::timeout(PROMPT, client(&url).indexers(None))
            .await
            .expect("the request went to the proxy")
            .unwrap();
        return;
    }
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "environment_proxies_are_ignored",
            "--exact",
            "--test-threads=1",
        ])
        .env(PROXY_CHILD, "1")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy");
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        child.env(name, &proxy_url);
    }
    let output = child.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    assert_eq!(
        proxy.accept().map_err(|e| e.kind()).err(),
        Some(std::io::ErrorKind::WouldBlock),
        "the proxy received a connection"
    );
}
