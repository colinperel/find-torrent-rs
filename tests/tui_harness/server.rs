//! Loopback HTTP/1.1 Prowlarr + TVmaze fixture for TUI tests.
//!
//! Always binds `127.0.0.1:0` (never reverse-DNS or external). Supports:
//! - exact request/header/body tallies
//! - per-indexer, search, probe, grab, and TVmaze async gates (released on Drop)
//! - per-indexer raw payloads, chunked gzip streams, and partial failures
//! - lost-ack POSTs (TCP close with zero response bytes after recording the POST)
#![allow(dead_code)]

use super::fixtures;
use find_torrent::airdates::local_today;
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, watch},
    task::JoinHandle,
};

#[derive(Clone)]
pub struct Gate {
    tx: Arc<watch::Sender<bool>>,
    rx: watch::Receiver<bool>,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self {
            tx: Arc::new(tx),
            rx,
        }
    }

    pub fn release(&self) {
        let _ = self.tx.send(true);
    }

    pub async fn wait(&self) {
        let mut rx = self.rx.clone();
        if *rx.borrow() {
            return;
        }
        let _ = tokio::time::timeout(Duration::from_secs(15), rx.wait_for(|&open| open)).await;
    }
}

pub type QueryParams = BTreeMap<String, Vec<String>>;
pub type HeaderMap = BTreeMap<String, String>;

#[derive(Clone, Debug)]
pub struct TvmazeCall {
    pub query: QueryParams,
    pub headers: HeaderMap,
}

#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub query: QueryParams,
    pub headers: HeaderMap,
    pub body: Option<Value>,
}

pub struct ServerState {
    pub requests: Vec<RecordedRequest>,
    pub search_calls: Vec<BTreeMap<String, Vec<String>>>,
    pub fail_grab_guids: HashSet<String>,
    pub grab_fail_message: String,
    pub lost_grab_guids: HashSet<String>,
    pub failing_search_requests: usize,
    pub fail_probes_remaining: usize,
    pub indexer_payload: Option<Value>,
    pub search_payloads: HashMap<String, Value>,
    pub gzip_searches: HashSet<String>,
    pub failing_indexers: HashSet<String>,
    pub probe_delay: Duration,
    pub search_delay: Duration,
    pub grab_delay: Duration,
    pub probe_gate: Option<Gate>,
    pub search_gate: Option<Gate>,
    pub grab_gate: Option<Gate>,
    pub indexer_gates: HashMap<String, Gate>,
    pub tvmaze_shows: HashMap<String, Value>,
    pub tvmaze_catalog: Vec<Value>,
    pub tvmaze_status: u16,
    pub tvmaze_body: Option<Vec<u8>>,
    pub tvmaze_gate: Option<Gate>,
    pub tvmaze_calls: Vec<TvmazeCall>,
}

impl Default for ServerState {
    fn default() -> Self {
        let mut tvmaze_shows = HashMap::new();
        tvmaze_shows.insert(
            "VisionQuest".to_string(),
            fixtures::visionquest_show(local_today()),
        );
        Self {
            requests: Vec::new(),
            search_calls: Vec::new(),
            fail_grab_guids: HashSet::new(),
            grab_fail_message: "download client refused".to_string(),
            lost_grab_guids: HashSet::new(),
            failing_search_requests: 0,
            fail_probes_remaining: 0,
            indexer_payload: None,
            search_payloads: HashMap::new(),
            gzip_searches: HashSet::new(),
            failing_indexers: HashSet::new(),
            probe_delay: Duration::ZERO,
            search_delay: Duration::ZERO,
            grab_delay: Duration::ZERO,
            probe_gate: None,
            search_gate: None,
            grab_gate: None,
            indexer_gates: HashMap::new(),
            tvmaze_shows,
            tvmaze_catalog: Vec::new(),
            tvmaze_status: 200,
            tvmaze_body: None,
            tvmaze_gate: None,
            tvmaze_calls: Vec::new(),
        }
    }
}

pub struct FakeProwlarr {
    pub url: String,
    pub state: Arc<Mutex<ServerState>>,
    pub probe_started: Arc<Notify>,
    pub search_started: Arc<Notify>,
    pub grab_started: Arc<Notify>,
    pub tvmaze_started: Arc<Notify>,
    task: JoinHandle<()>,
}

impl FakeProwlarr {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(ServerState::default()));
        let probe_started = Arc::new(Notify::new());
        let search_started = Arc::new(Notify::new());
        let grab_started = Arc::new(Notify::new());
        let tvmaze_started = Arc::new(Notify::new());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}/");

        let s = state.clone();
        let ps = probe_started.clone();
        let ss = search_started.clone();
        let gs = grab_started.clone();
        let ts = tvmaze_started.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let s = s.clone();
                let ps = ps.clone();
                let ss = ss.clone();
                let gs = gs.clone();
                let ts = ts.clone();
                tokio::spawn(async move {
                    serve_connection(stream, s, ps, ss, gs, ts).await;
                });
            }
        });

        Self {
            url,
            state,
            probe_started,
            search_started,
            grab_started,
            tvmaze_started,
            task,
        }
    }

    pub fn tvmaze_url(&self) -> String {
        format!("{}tvmaze/", self.url)
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, ServerState> {
        self.state.lock().unwrap()
    }

    pub fn set_fail_searches(&self, searches: usize) {
        let mut st = self.lock();
        let count = st
            .indexer_payload
            .as_ref()
            .and_then(Value::as_array)
            .map_or(2, |rows| {
                rows.iter()
                    .filter(|r| r.get("enable").and_then(Value::as_bool).unwrap_or(true))
                    .count()
                    .max(1)
            });
        st.failing_search_requests = searches * count;
    }

    pub fn posts(&self) -> Vec<Value> {
        self.lock()
            .requests
            .iter()
            .filter(|r| r.method == "POST")
            .filter_map(|r| r.body.clone())
            .collect()
    }

    pub fn raw_search_calls(&self) -> Vec<BTreeMap<String, Vec<String>>> {
        self.lock().search_calls.clone()
    }

    /// Group consecutive per-indexer fan-out requests that share non-`indexerIds`
    /// parameters and disjoint `indexerIds` into logical searches, matching the oracle.
    pub fn search_params(&self) -> Vec<BTreeMap<String, Vec<String>>> {
        let calls = self.raw_search_calls();
        let mut searches: Vec<BTreeMap<String, Vec<String>>> = Vec::new();
        let mut last_key: Option<BTreeMap<String, Vec<String>>> = None;
        for params in calls {
            let mut key = params.clone();
            key.remove("indexerIds");
            let ids = params.get("indexerIds").cloned().unwrap_or_default();
            let mergeable = searches.last().is_some_and(|prev| {
                last_key.as_ref() == Some(&key)
                    && prev
                        .get("indexerIds")
                        .is_none_or(|prev_ids| ids.iter().all(|id| !prev_ids.contains(id)))
            });
            if mergeable && let Some(prev) = searches.last_mut() {
                let entry = prev.entry("indexerIds".to_string()).or_default();
                entry.extend(ids);
                entry.sort();
            } else {
                searches.push(params);
                last_key = Some(key);
            }
        }
        searches
    }

    pub fn search_queries(&self) -> Vec<String> {
        self.search_params()
            .into_iter()
            .map(|p| {
                p.get("query")
                    .and_then(|v| v.first())
                    .cloned()
                    .unwrap_or_default()
            })
            .collect()
    }

    pub fn searches(&self) -> usize {
        self.search_queries().len()
    }

    pub fn tvmaze_calls(&self) -> Vec<TvmazeCall> {
        self.lock().tvmaze_calls.clone()
    }

    pub fn release_all_gates(&self) {
        let st = self.lock();
        if let Some(g) = &st.probe_gate {
            g.release();
        }
        if let Some(g) = &st.search_gate {
            g.release();
        }
        if let Some(g) = &st.grab_gate {
            g.release();
        }
        if let Some(g) = &st.tvmaze_gate {
            g.release();
        }
        for g in st.indexer_gates.values() {
            g.release();
        }
    }
}

impl Drop for FakeProwlarr {
    fn drop(&mut self) {
        self.release_all_gates();
        self.task.abort();
    }
}

struct ParsedHttp {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

async fn read_http_request(stream: &mut TcpStream) -> Option<ParsedHttp> {
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = head_str.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buf.len() < body_start + content_len {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[body_start..(body_start + content_len).min(buf.len())].to_vec();
    Some(ParsedHttp {
        method,
        target,
        headers,
        body,
    })
}

fn split_target(target: &str) -> (String, BTreeMap<String, Vec<String>>) {
    let (path, query_str) = target.split_once('?').unwrap_or((target, ""));
    let mut params: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if !query_str.is_empty() {
        for (k, v) in url::form_urlencoded::parse(query_str.as_bytes()) {
            params
                .entry(k.into_owned())
                .or_default()
                .push(v.into_owned());
        }
    }
    (path.to_string(), params)
}

fn status_reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        401 => "Unauthorized",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "Status",
    }
}

async fn write_bytes(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status_reason(status),
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
}

async fn write_json(stream: &mut TcpStream, status: u16, payload: &Value, compress: bool) {
    let raw = serde_json::to_vec(payload).unwrap();
    if !compress {
        write_bytes(stream, status, "application/json", &raw).await;
        return;
    }
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&raw).unwrap();
    let compressed = gz.finish().unwrap();
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        status_reason(status)
    );
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    for chunk in compressed.chunks(23) {
        let prefix = format!("{:x}\r\n", chunk.len());
        if stream.write_all(prefix.as_bytes()).await.is_err()
            || stream.write_all(chunk).await.is_err()
            || stream.write_all(b"\r\n").await.is_err()
        {
            return;
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n").await;
    let _ = stream.flush().await;
}

fn filter_by_indexer_ids(rows: Vec<Value>, only_ids: Option<&Vec<String>>) -> Value {
    let Some(ids) = only_ids else {
        return Value::Array(rows);
    };
    let filtered = rows
        .into_iter()
        .filter(|row| {
            row.get("indexerId")
                .map(|v| match v {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    _ => String::new(),
                })
                .is_some_and(|id| ids.contains(&id))
        })
        .collect();
    Value::Array(filtered)
}

fn search_fixture_for(query: &str, params: &BTreeMap<String, Vec<String>>) -> Vec<Value> {
    if query == "nothing" {
        vec![]
    } else if query == "big"
        || params
            .get("categories")
            .is_some_and(|c| c.len() == 1 && c[0] == "7000")
    {
        fixtures::big_releases()
    } else if query == "grabbable" {
        fixtures::releases_default().into_iter().take(2).collect()
    } else if query == "hostile" {
        let mut v = fixtures::releases_default();
        v.push(fixtures::hostile_release());
        v
    } else if query == "links" {
        fixtures::link_releases()
    } else if query == "rich" {
        let mut v = vec![fixtures::rich_release()];
        v.extend(fixtures::releases_default());
        v
    } else if query.starts_with("moreepisodes") {
        fixtures::more_episodes_releases()
    } else if query.starts_with("resolutionfixture") {
        fixtures::resolution_fixture_releases()
    } else if query.starts_with("kindfixture") {
        fixtures::kind_fixture_releases()
    } else if query.starts_with("seasonfixture") {
        fixtures::season_releases()
    } else if query.starts_with("seasononly13") {
        fixtures::only13_releases()
    } else if query.starts_with("shared") {
        fixtures::shared_releases()
    } else if query == "unshared" {
        fixtures::unshared_releases()
    } else if query == "prefixonly" {
        fixtures::prefix_only_releases()
    } else if query == "longtitle" {
        let mut v = fixtures::releases_default();
        v.push(fixtures::long_title_release());
        v
    } else if query == "ages" {
        fixtures::age_releases()
    } else if query == "languageowned" {
        fixtures::language_owned_releases()
    } else if query == "languages" {
        fixtures::language_fixture_releases()
    } else if query == "dune" {
        fixtures::dune_releases()
    } else if query.starts_with("Severance") {
        fixtures::severance_releases()
    } else if query.starts_with("VisionQuest") {
        fixtures::visionquest_releases()
    } else {
        fixtures::releases_default()
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    state: Arc<Mutex<ServerState>>,
    probe_started: Arc<Notify>,
    search_started: Arc<Notify>,
    grab_started: Arc<Notify>,
    tvmaze_started: Arc<Notify>,
) {
    let Some(req) = read_http_request(&mut stream).await else {
        return;
    };
    let (path, params) = split_target(&req.target);

    if req.method == "POST" {
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
        let guid = body
            .get("guid")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let (failing, lost, fail_msg, delay, gate) = {
            let mut st = state.lock().unwrap();
            st.requests.push(RecordedRequest {
                method: "POST".to_string(),
                path: path.clone(),
                query: params.clone(),
                headers: req.headers.clone(),
                body: Some(body.clone()),
            });
            (
                st.fail_grab_guids.contains(&guid),
                st.lost_grab_guids.contains(&guid),
                st.grab_fail_message.clone(),
                st.grab_delay,
                st.grab_gate.clone(),
            )
        };
        grab_started.notify_waiters();
        if let Some(g) = gate {
            g.wait().await;
        }
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if lost {
            // Drop the TCP connection unanswered after recording the POST.
            drop(stream);
            return;
        }
        if failing {
            write_json(&mut stream, 500, &json!({"message": fail_msg}), false).await;
        } else {
            write_json(&mut stream, 200, &body, false).await;
        }
        return;
    }

    let (fail_search, fail_probe) = {
        let mut st = state.lock().unwrap();
        st.requests.push(RecordedRequest {
            method: req.method.clone(),
            path: path.clone(),
            query: params.clone(),
            headers: req.headers.clone(),
            body: None,
        });
        if path == "/api/v1/search" {
            st.search_calls.push(params.clone());
        }
        let fs = if path == "/api/v1/search" && st.failing_search_requests > 0 {
            st.failing_search_requests -= 1;
            true
        } else {
            false
        };
        let fp = if path == "/api/v1/indexer" && st.fail_probes_remaining > 0 {
            st.fail_probes_remaining -= 1;
            true
        } else {
            false
        };
        (fs, fp)
    };

    if path == "/tvmaze/search/shows" {
        let (status, matches) = {
            let st = state.lock().unwrap();
            let q = params
                .get("q")
                .and_then(|v| v.first())
                .map(String::as_str)
                .unwrap_or("");
            let matches: Vec<Value> = st
                .tvmaze_catalog
                .iter()
                .filter(|show| show.get("name").and_then(Value::as_str) == Some(q))
                .map(|show| json!({"show": show}))
                .collect();
            (st.tvmaze_status, Value::Array(matches))
        };
        write_json(&mut stream, status, &matches, false).await;
    } else if let Some(id_str) = path.strip_prefix("/tvmaze/shows/") {
        let found = {
            let st = state.lock().unwrap();
            st.tvmaze_catalog
                .iter()
                .find(|show| {
                    show.get("id")
                        .map(|v| match v {
                            Value::Number(n) => n.to_string(),
                            Value::String(s) => s.clone(),
                            _ => String::new(),
                        })
                        .as_deref()
                        == Some(id_str)
                })
                .cloned()
        };
        match found {
            Some(show) => write_json(&mut stream, 200, &show, false).await,
            None => write_json(&mut stream, 404, &json!({}), false).await,
        }
    } else if path == "/tvmaze/singlesearch/shows" {
        let gate = {
            let mut st = state.lock().unwrap();
            st.tvmaze_calls.push(TvmazeCall {
                query: params.clone(),
                headers: req.headers.clone(),
            });
            st.tvmaze_gate.clone()
        };
        tvmaze_started.notify_waiters();
        if let Some(g) = gate {
            g.wait().await;
        }
        let (status, raw_body, show) = {
            let st = state.lock().unwrap();
            let q = params
                .get("q")
                .and_then(|v| v.first())
                .map(String::as_str)
                .unwrap_or("");
            (
                st.tvmaze_status,
                st.tvmaze_body.clone(),
                st.tvmaze_shows.get(q).cloned(),
            )
        };
        if let Some(raw) = raw_body {
            write_bytes(&mut stream, status, "application/json", &raw).await;
        } else if status != 200 {
            write_json(&mut stream, status, &json!({}), false).await;
        } else if let Some(show) = show {
            write_json(&mut stream, 200, &show, false).await;
        } else {
            write_json(&mut stream, 404, &json!({}), false).await;
        }
    } else if path == "/api/v1/indexer" {
        let (delay, gate, payload) = {
            let st = state.lock().unwrap();
            (
                st.probe_delay,
                st.probe_gate.clone(),
                st.indexer_payload.clone(),
            )
        };
        probe_started.notify_waiters();
        if let Some(g) = gate {
            g.wait().await;
        }
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if fail_probe {
            write_json(&mut stream, 401, &json!({"message": "bad key"}), false).await;
        } else {
            let body = payload.unwrap_or_else(fixtures::indexers_default);
            write_json(&mut stream, 200, &body, false).await;
        }
    } else if path == "/api/v1/search" {
        let only_ids = params.get("indexerIds").cloned();
        search_started.notify_waiters();
        let (search_gate, id_gates, delay) = {
            let st = state.lock().unwrap();
            let id_gates: Vec<Gate> = only_ids
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter_map(|id| st.indexer_gates.get(id).cloned())
                .collect();
            (st.search_gate.clone(), id_gates, st.search_delay)
        };
        if let Some(g) = search_gate {
            g.wait().await;
        }
        for g in id_gates {
            g.wait().await;
        }
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let (failing_indexer, custom_payload, compress) = {
            let st = state.lock().unwrap();
            let failing_indexer = only_ids
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|id| st.failing_indexers.contains(id));
            let first_id = only_ids
                .as_deref()
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or_default();
            (
                failing_indexer,
                st.search_payloads.get(&first_id).cloned(),
                st.gzip_searches.contains(&first_id),
            )
        };
        if fail_search || failing_indexer {
            write_json(
                &mut stream,
                500,
                &json!({"message": "indexer error"}),
                false,
            )
            .await;
            return;
        }
        if let Some(payload) = custom_payload {
            write_json(&mut stream, 200, &payload, compress).await;
            return;
        }
        let query = params
            .get("query")
            .and_then(|v| v.first())
            .map(String::as_str)
            .unwrap_or("");
        let rows = search_fixture_for(query, &params);
        let payload = filter_by_indexer_ids(rows, only_ids.as_ref());
        write_json(&mut stream, 200, &payload, compress).await;
    } else {
        write_json(&mut stream, 404, &json!({}), false).await;
    }
}
