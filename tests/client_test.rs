//! Prowlarr client behavior against real loopback servers with fake keys.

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
use find_torrent::client::*;
use find_torrent::models::{IndexerRef, Release};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use url::Url;

const KEY: &str = "fake-test-key";
const SECRET: &str = "https://tracker.invalid/FAKE_PATH?passkey=FAKE_TRACKER_SECRET";
/// Generous bound for operations that must finish "promptly".
const PROMPT: Duration = Duration::from_secs(10);

async fn serve(router: Router) -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await });
    Url::parse(&format!("http://{address}/")).unwrap()
}

/// A server whose every connection is handled by `handle`, for wire-level faults.
async fn raw_server<F, Fut>(handle: F) -> Url
where
    F: Fn(TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(handle(stream));
        }
    });
    Url::parse(&format!("http://{address}/")).unwrap()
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
        indexer_id: id,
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
        limit: 10,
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
        .search("a b&c", 7, &[3], &[2000, 5000], None)
        .await
        .unwrap();
    assert_eq!(found.rows[0].title, "Fictional");
    assert_eq!(
        prowlarr.indexers(None).await.unwrap().rows,
        [indexer(3, "YTS")]
    );
    let browse = prowlarr.search("", 400, &[], &[], None).await.unwrap();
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
        let error = prowlarr.search(mode, 10, &[], &[], None).await.unwrap_err();
        assert_eq!(error, expected, "{mode}");
        assert_scrubbed(&error);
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
        .search("lost", 10, &[], &[], None)
        .await
        .unwrap_err();
    assert!(
        error.starts_with(&format!("cannot reach Prowlarr at {} (", origin(&url))),
        "{error}"
    );

    let requests = requests.lock().unwrap();
    let count = |prefix: &str| requests.iter().filter(|l| l.starts_with(prefix)).count();
    assert_eq!(count("POST /api/v1/search"), 1, "{requests:?}");
    assert_eq!(count("GET /api/v1/search"), 1, "{requests:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_timeout_is_reported_by_kind() {
    let url = raw_server(|mut stream| async move {
        let _ = read_request(&mut stream).await;
        std::future::pending::<()>().await;
    })
    .await;
    let error = client(&url)
        .search("slow", 10, &[], &[], Some(Duration::from_millis(200)))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        format!("cannot reach Prowlarr at {} (Timeout)", origin(&url))
    );
}

/// A server that sends `head` and `body`, then holds the connection open.
async fn held_open(head: String, body: Vec<u8>) -> Url {
    let body = Arc::new(body);
    raw_server(move |mut stream| {
        let (head, body) = (head.clone(), body.clone());
        async move {
            let _ = read_request(&mut stream).await;
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&body).await;
            std::future::pending::<()>().await;
        }
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn bodies_are_abandoned_at_the_wire_and_decoded_caps() {
    let limit = "Prowlarr response exceeds the 8,388,608-byte limit while searching";
    // Over the wire cap, with more promised: the read stops at the cap.
    let wire = vec![b' '; MAX_JSON_RESPONSE_BYTES + 1];
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
        wire.len() + 10
    );
    let url = held_open(head, wire).await;
    let error = tokio::time::timeout(PROMPT, client(&url).search("big", 10, &[], &[], None))
        .await
        .expect("waited for more bytes past the wire cap")
        .unwrap_err();
    assert_eq!(error, limit);

    // A small gzip member that inflates past the cap is abandoned while more
    // compressed data is still pending.
    let bomb = gzip(&vec![b' '; MAX_JSON_RESPONSE_BYTES + 1]);
    assert!(bomb.len() < MAX_JSON_RESPONSE_BYTES / 100);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
        bomb.len() * 2
    );
    let url = held_open(head, bomb).await;
    let error = tokio::time::timeout(PROMPT, client(&url).search("bomb", 10, &[], &[], None))
        .await
        .expect("waited for more bytes past the decoded cap")
        .unwrap_err();
    assert_eq!(error, limit);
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
    let search = |mode: &'static str| prowlarr.search(mode, 10, &[], &[], None);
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
        let error = search(mode).await.unwrap_err();
        assert_eq!(error, expected, "{mode}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn targets_resolve_enabled_indexers_by_folded_substring() {
    let url = serve(Router::new().route(
        "/{set}/api/v1/indexer",
        get(|Path(set): Path<String>| async move {
            axum::Json(match set.as_str() {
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
    let mixed = client(&url.join("mixed/").unwrap());
    let all = search_targets(&mixed, None, None).await.unwrap();
    assert_eq!(all.rows, [indexer(1, "The Pirate Bay"), indexer(2, "YTS")]);
    assert_eq!(all.skipped, 1);
    let pirate = search_targets(&mixed, Some("pIRATE"), None).await.unwrap();
    assert_eq!(pirate.rows, [indexer(1, "The Pirate Bay")]);

    let unknown = search_targets(&mixed, Some("it's"), None)
        .await
        .unwrap_err();
    assert_eq!(
        unknown,
        TargetError::Usage(
            "no Prowlarr indexer name contains \"it's\"; available: NZBGeek, The Pirate Bay, YTS; skipped 1 invalid indexer row".into()
        )
    );
    let disabled = search_targets(&mixed, Some("geek"), None)
        .await
        .unwrap_err();
    assert_eq!(
        disabled,
        TargetError::Usage(
            "every indexer matching 'geek' is disabled in Prowlarr: NZBGeek; skipped 1 invalid indexer row".into()
        )
    );
    let none = search_targets(&client(&url.join("disabled/").unwrap()), None, None)
        .await
        .unwrap_err();
    assert_eq!(
        none,
        TargetError::Prowlarr("Prowlarr has no enabled indexers to search".into())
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
        assert_eq!(first.indexer.indexer_id, 2);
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
    let failures: Vec<_> = merged
        .failures()
        .map(|f| (f.indexer.name.as_str(), f.error.as_deref().unwrap()))
        .collect();
    assert_eq!(
        failures,
        [("YTS", "Prowlarr returned HTTP 500 while searching")]
    );

    let shared = search_all(&prowlarr, &targets, &request("shared"))
        .await
        .unwrap_err();
    assert_eq!(shared, "Prowlarr returned HTTP 500 while searching");
    let distinct = search_all(&prowlarr, &targets, &request("distinct"))
        .await
        .unwrap_err();
    assert_eq!(
        distinct,
        "every indexer search failed: The Pirate Bay: Prowlarr returned HTTP 500 while searching; YTS: Prowlarr returned invalid JSON while searching"
    );
    assert_scrubbed(&distinct);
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
        hung.spawn(async move { searches.search("hang", 10, &[], &[], None).await });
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
        .search("short", 10, &[], &[], Some(Duration::from_millis(200)))
        .await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(
        short.unwrap_err(),
        format!("cannot reach Prowlarr at {} (PoolTimeout)", origin(&url))
    );

    let release = release("guid");
    let (search, grab_same_pool, grab_own_pool) = tokio::join!(
        searches.search("more", 10, &[], &[], None),
        searches.grab(&release),
        tokio::time::timeout(Duration::from_secs(2), grabs.grab(&release)),
    );
    assert_eq!(
        search.unwrap_err(),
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

const PROXY_CHILD: &str = "FIND_TORRENT_TEST_PROXY_CHILD";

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
