//! A loopback Prowlarr + TVmaze for the workflow tests.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, Semaphore, mpsc};
use url::Url;

use crate::client::ProwlarrClient;
use crate::tui::dialogs::{Effect, ModalCx, WorkflowDeps, WorkflowMsg, Workflows};
use crate::tui::search::Spawn;

pub const KEY: &str = "fixture-key";
pub const PROMPT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Shared {
    pub indexers: Vec<(u64, &'static str)>,
    pub search_payloads: HashMap<u64, Vec<Value>>,
    pub failing_indexers: HashSet<u64>,
    /// (indexer id, query, categories) per search request.
    pub searches: Vec<(u64, String, Vec<String>)>,
    pub posts: Vec<Value>,
    /// Grab status by guid; 200 when absent.
    pub grab_status: HashMap<String, u16>,
    pub tvmaze_catalog: Vec<Value>,
    pub tvmaze_status: u16,
    /// Emit this many transient HTTP 429 responses (with `Retry-After: 0`)
    /// before resuming normal `tvmaze_status` handling.
    pub tvmaze_rate_limits: usize,
    pub tvmaze_requests: usize,
}

pub struct Fake {
    pub url: Url,
    state: Arc<Mutex<Shared>>,
    /// Grabs wait for a permit each; searches wait on `search_permits`.
    pub grab_permits: Arc<Semaphore>,
    pub search_permits: Arc<Semaphore>,
    pub tvmaze_permits: Arc<Semaphore>,
    grabs_started: Arc<AtomicUsize>,
    searches_started: Arc<AtomicUsize>,
    signal: Arc<Notify>,
}

#[derive(Clone)]
struct App {
    state: Arc<Mutex<Shared>>,
    grab_permits: Arc<Semaphore>,
    search_permits: Arc<Semaphore>,
    tvmaze_permits: Arc<Semaphore>,
    grabs_started: Arc<AtomicUsize>,
    searches_started: Arc<AtomicUsize>,
    signal: Arc<Notify>,
}

fn query_pairs(query: Option<String>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

async fn indexers(State(app): State<App>) -> Json<Value> {
    let state = app.state.lock().unwrap_or_else(|e| e.into_inner());
    Json(Value::Array(
        state
            .indexers
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name, "enable": true}))
            .collect(),
    ))
}

async fn search(State(app): State<App>, RawQuery(query): RawQuery) -> Response {
    let pairs = query_pairs(query);
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let id: u64 = get("indexerIds")
        .and_then(|v| v.parse().ok())
        .unwrap_or_default();
    let categories = pairs
        .iter()
        .filter(|(k, _)| k == "categories")
        .map(|(_, v)| v.clone())
        .collect();
    app.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .searches
        .push((id, get("query").unwrap_or_default(), categories));
    app.searches_started.fetch_add(1, Ordering::SeqCst);
    app.signal.notify_waiters();
    if let Ok(permit) = app.search_permits.acquire().await {
        permit.forget();
    }
    let state = app.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.failing_indexers.contains(&id) {
        return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
    }
    Json(Value::Array(
        state.search_payloads.get(&id).cloned().unwrap_or_default(),
    ))
    .into_response()
}

async fn grab(State(app): State<App>, Json(body): Json<Value>) -> Response {
    app.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .posts
        .push(body.clone());
    app.grabs_started.fetch_add(1, Ordering::SeqCst);
    app.signal.notify_waiters();
    if let Ok(permit) = app.grab_permits.acquire().await {
        permit.forget();
    }
    let guid = body["guid"].as_str().unwrap_or_default();
    let status = app
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .grab_status
        .get(guid)
        .copied()
        .unwrap_or(200);
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    (status, Json(json!({"message": "indexer refused"}))).into_response()
}

async fn tvmaze_gate(app: &App) -> Option<Response> {
    app.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tvmaze_requests += 1;
    app.signal.notify_waiters();
    if let Ok(permit) = app.tvmaze_permits.acquire().await {
        permit.forget();
    }
    let mut state = app.state.lock().unwrap_or_else(|e| e.into_inner());
    if state.tvmaze_rate_limits > 0 {
        state.tvmaze_rate_limits -= 1;
        return Some((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")]).into_response());
    }
    if state.tvmaze_status == 429 {
        return Some((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")]).into_response());
    }
    (state.tvmaze_status != 200).then(|| {
        StatusCode::from_u16(state.tvmaze_status)
            .unwrap_or(StatusCode::OK)
            .into_response()
    })
}

async fn tvmaze_search(State(app): State<App>, RawQuery(query): RawQuery) -> Response {
    if let Some(refused) = tvmaze_gate(&app).await {
        return refused;
    }
    let pairs = query_pairs(query);
    let q = pairs
        .iter()
        .find(|(k, _)| k == "q")
        .map(|(_, v)| v.to_lowercase())
        .unwrap_or_default();
    let state = app.state.lock().unwrap_or_else(|e| e.into_inner());
    let hits: Vec<Value> = state
        .tvmaze_catalog
        .iter()
        .filter(|show| show["name"].as_str().unwrap_or_default().to_lowercase() == q)
        .map(|show| json!({"show": {"id": show["id"], "name": show["name"]}}))
        .collect();
    Json(Value::Array(hits)).into_response()
}

async fn tvmaze_show(State(app): State<App>, Path(id): Path<u64>) -> Response {
    if let Some(refused) = tvmaze_gate(&app).await {
        return refused;
    }
    let state = app.state.lock().unwrap_or_else(|e| e.into_inner());
    match state
        .tvmaze_catalog
        .iter()
        .find(|show| show["id"] == json!(id))
    {
        Some(show) => Json(show.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

impl Fake {
    pub async fn start() -> Self {
        let state = Arc::new(Mutex::new(Shared {
            indexers: vec![(1, "Fixture One"), (2, "YTS")],
            tvmaze_status: 200,
            ..Shared::default()
        }));
        let app = App {
            state: state.clone(),
            grab_permits: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS / 2)),
            search_permits: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS / 2)),
            tvmaze_permits: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS / 2)),
            grabs_started: Arc::new(AtomicUsize::new(0)),
            searches_started: Arc::new(AtomicUsize::new(0)),
            signal: Arc::new(Notify::new()),
        };
        let router = Router::new()
            .route("/api/v1/indexer", get(indexers))
            .route("/api/v1/search", get(search).post(grab))
            .route("/tvmaze/search/shows", get(tvmaze_search))
            .route("/tvmaze/shows/{id}", get(tvmaze_show))
            .with_state(app.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("loopback listener");
        let address = listener.local_addr().expect("loopback address");
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self {
            url: Url::parse(&format!("http://{address}/")).expect("loopback url"),
            state,
            grab_permits: app.grab_permits,
            search_permits: app.search_permits,
            tvmaze_permits: app.tvmaze_permits,
            grabs_started: app.grabs_started,
            searches_started: app.searches_started,
            signal: app.signal,
        }
    }

    pub fn state(&self) -> MutexGuard<'_, Shared> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hold every later grab (or search) until permits are added.
    pub fn hold_grabs(&self) {
        let _ = self.grab_permits.forget_permits(usize::MAX);
    }

    pub fn hold_searches(&self) {
        let _ = self.search_permits.forget_permits(usize::MAX);
    }

    pub fn hold_tvmaze(&self) {
        let _ = self.tvmaze_permits.forget_permits(usize::MAX);
    }

    pub fn posts(&self) -> Vec<Value> {
        self.state().posts.clone()
    }

    pub fn search_queries(&self) -> Vec<String> {
        let mut queries: Vec<String> = Vec::new();
        for (_, query, _) in &self.state().searches {
            if !queries.contains(query) {
                queries.push(query.clone());
            }
        }
        queries
    }

    async fn wait_for(&self, counter: &AtomicUsize, count: usize) {
        tokio::time::timeout(PROMPT, async {
            loop {
                let notified = self.signal.notified();
                if counter.load(Ordering::SeqCst) >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{count} requests never started"));
    }

    pub async fn wait_grabs(&self, count: usize) {
        self.wait_for(&self.grabs_started, count).await;
    }

    pub async fn wait_tvmaze(&self, count: usize) {
        tokio::time::timeout(PROMPT, async {
            loop {
                let notified = self.signal.notified();
                if self.state().tvmaze_requests >= count {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{count} TVmaze requests never started"));
    }

    pub async fn wait_searches(&self, count: usize) {
        self.wait_for(&self.searches_started, count).await;
    }

    pub fn tvmaze_url(&self) -> String {
        self.url.join("tvmaze/").expect("tvmaze url").to_string()
    }
}

/// Workflows wired to `fake`, with the app's event loop played by the test.
pub struct Harness {
    pub workflows: Workflows,
    pub messages: mpsc::UnboundedReceiver<WorkflowMsg>,
    pub cx: ModalCx,
    pub clipboard: String,
    pub effects: Vec<Effect>,
}

impl Harness {
    pub fn new(fake: &Fake, tvmaze: bool, width: u16, height: u16) -> Self {
        Self::with_cache(fake, tvmaze, None, width, height)
    }

    pub fn with_cache(
        fake: &Fake,
        tvmaze: bool,
        tvmaze_cache_path: Option<std::path::PathBuf>,
        width: u16,
        height: u16,
    ) -> Self {
        let (sender, messages) = mpsc::unbounded_channel();
        let handle = tokio::runtime::Handle::current();
        let spawn: Spawn = Arc::new(move |work| {
            handle.spawn(work);
        });
        let client = || ProwlarrClient::new(&fake.url, KEY).expect("client");
        let workflows = Workflows::new(WorkflowDeps {
            grab_client: client(),
            search_client: client(),
            limit: 50u64.into(),
            tvmaze_url: tvmaze.then(|| fake.tvmaze_url()),
            tvmaze_cache_path,
            spawn,
            post: Arc::new(move |msg| {
                let _ = sender.send(msg);
            }),
        });
        Self {
            workflows,
            messages,
            cx: ModalCx { width, height },
            clipboard: String::new(),
            effects: Vec::new(),
        }
    }

    pub fn confirm(&mut self) {
        assert!(self.text().contains("y grab"));
        self.press(&[ch('y')]);
    }

    pub fn press(&mut self, keys: &[crossterm::event::KeyEvent]) {
        for key in keys {
            let effects = self
                .workflows
                .handle_key(*key, &self.cx, &mut self.clipboard);
            self.effects.extend(effects);
        }
    }

    /// Deliver one worker message, as the app loop does.
    pub async fn step(&mut self) {
        let msg = tokio::time::timeout(PROMPT, self.messages.recv())
            .await
            .ok()
            .flatten()
            .expect("a worker message");
        let effects = self.workflows.apply(msg);
        self.effects.extend(effects);
    }

    /// Deliver messages until `done` holds.
    pub async fn until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        while !done(self) {
            self.step().await;
        }
    }

    /// Deliver messages until none arrives for a moment.
    pub async fn settle(&mut self) {
        while let Ok(Some(msg)) =
            tokio::time::timeout(Duration::from_millis(300), self.messages.recv()).await
        {
            let effects = self.workflows.apply(msg);
            self.effects.extend(effects);
        }
    }

    /// The screen as text rows, dialogs over a blank main screen.
    pub fn buffer(&mut self) -> ratatui::buffer::Buffer {
        let backend = ratatui::backend::TestBackend::new(self.cx.width, self.cx.height);
        let mut terminal = ratatui::Terminal::new(backend).expect("test terminal");
        let cx = self.cx;
        terminal
            .draw(|frame| self.workflows.render(frame, &cx))
            .expect("draw");
        self.workflows.painted();
        terminal.backend().buffer().clone()
    }

    pub fn screen(&mut self) -> Vec<String> {
        let buffer = self.buffer();
        (0..buffer.area.height)
            .map(|y| {
                let mut row = String::new();
                let mut x = 0;
                while x < buffer.area.width {
                    let cell = &buffer[(x, y)];
                    row.push_str(cell.symbol());
                    x += 1;
                }
                row.trim_end().to_owned()
            })
            .collect()
    }

    pub fn text(&mut self) -> String {
        self.screen().join("\n")
    }

    pub fn toasts(&self) -> Vec<String> {
        self.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Notify { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }
}

pub fn key(code: crossterm::event::KeyCode) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE)
}

/// A typed character as crossterm decodes a legacy terminal's byte: a
/// capital letter arrives with Shift.
pub fn ch(c: char) -> crossterm::event::KeyEvent {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mods = if c.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    KeyEvent::new(KeyCode::Char(c), mods)
}

pub fn ctrl(c: char) -> crossterm::event::KeyEvent {
    crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char(c),
        crossterm::event::KeyModifiers::CONTROL,
    )
}

/// A torrent release on `indexer_id` with `guid`.
pub fn release(title: &str, guid: &str, indexer_id: u64) -> crate::models::Release {
    let payload = json!({
        "title": title, "indexer": "Fixture", "protocol": "torrent", "guid": guid,
        "indexerId": indexer_id, "seeders": 100, "size": 2_000_000_000u64,
    });
    crate::models::Release::from_payload(&payload).expect("valid fixture release")
}

/// Rows numbered from 1.
pub fn rows(releases: Vec<crate::models::Release>) -> Vec<crate::tui::state::ResultRow> {
    releases
        .into_iter()
        .enumerate()
        .map(|(i, release)| crate::tui::state::ResultRow::new(i + 1, release))
        .collect()
}
