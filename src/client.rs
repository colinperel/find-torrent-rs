//! The Prowlarr HTTP client, indexer-name resolution, and per-indexer fan-out.
//!
//! Upstream error bodies, messages, and redirect targets never reach an
//! error's text: callers see the operation, the status, and built-in guidance
//! only.

pub(crate) mod payload;

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use reqwest::header::{HeaderValue, LOCATION};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::formatting::{ellipsize, printable};
use crate::models::{IndexerRef, Magnitude, ParsedRows, Release, invalid_rows_note};
use crate::titles::casefold;
pub use crate::transport::MAX_JSON_RESPONSE_BYTES;
use crate::transport::{
    BodyError, TransportFailure, bounded_json, safe_http_client, transport_kind,
};
use payload::{parse_indexer_payload, parse_search_for_indexers};

pub const SEARCH_PATH: &str = "api/v1/search";
pub const INDEXER_PATH: &str = "api/v1/indexer";
/// Default read budget for searches, listings, and grabs. Not a total deadline.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a request waits for a free connection slot, unless its override
/// is shorter.
pub const POOL_TIMEOUT: Duration = Duration::from_secs(5);
/// Per-indexer searches in flight at once per fan-out.
pub const MAX_PARALLEL_SEARCHES: usize = 16;
/// Requests in flight at once per client, across search generations.
pub const MAX_CONNECTIONS: usize = 100;
/// Pauses before retrying a request whose connection could not be set up.
/// Only connection setup is retried: nothing was sent, so nothing can replay.
const CONNECT_RETRY_DELAYS: [Duration; 2] = [Duration::ZERO, Duration::from_millis(500)];
/// Indexer names listed in a usage error, in terminal cells.
const MAX_INDEXER_LIST: usize = 300;
const UNKNOWN_GRAB: &str = "grab outcome is unknown; check Prowlarr history before retrying";

/// A Prowlarr API client. Clones share one transport pool and admission limit
/// ([`MAX_CONNECTIONS`] requests in flight), even with timeout overrides.
/// Build a dedicated client for grabs so abandoned searches cannot starve them.
#[derive(Clone)]
pub struct ProwlarrClient {
    http: Client,
    base_url: Url,
    /// Scheme, host, and port: all that diagnostics ever show of the URL.
    origin: String,
    api_key: HeaderValue,
    slots: Arc<Semaphore>,
}

impl fmt::Debug for ProwlarrClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProwlarrClient")
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// Why a grab failed, by what Prowlarr may have done with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabOutcome {
    /// The request was provably never sent.
    NotSent,
    /// Prowlarr answered with a client error: it refused the grab.
    Rejected,
    /// The request may have reached Prowlarr; never replay it.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabError {
    pub outcome: GrabOutcome,
    pub message: String,
}

impl fmt::Display for GrabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GrabError {}

/// Why search targets could not be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetError {
    /// The `--indexer` needle matches nothing usable (a usage error).
    Usage(String),
    /// Prowlarr failed or has nothing to search.
    Prowlarr(String),
}

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) | Self::Prowlarr(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for TargetError {}

/// Discovery diagnostics must not expose even the origin included in ordinary
/// connection errors. Classify at the source, never by parsing a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderFailure {
    Authentication,
    Connectivity,
    Timeout,
    InvalidData,
    NoEnabledIndexers,
    Http(u16),
}

/// A classified failure. Display text may include the configured origin,
/// never the base path, credentials or an upstream response body.
#[derive(Debug)]
pub struct ProviderError {
    pub kind: ProviderFailure,
    message: String,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

impl ProviderError {
    fn invalid_data(message: String) -> Self {
        Self {
            kind: ProviderFailure::InvalidData,
            message,
        }
    }
}

/// A transport failure before any HTTP status arrived.
struct SendFailure {
    kind: TransportFailure,
    /// The request provably never left this process.
    unsent: bool,
}

impl ProwlarrClient {
    /// A client for `base_url`; the key rides only on this client's requests.
    ///
    /// Whether a host may receive the key is the configuration's decision;
    /// this only refuses URLs no request should be built from.
    pub fn new(base_url: &Url, api_key: &str) -> Result<Self, String> {
        if !matches!(base_url.scheme(), "http" | "https")
            || base_url.host().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
        {
            return Err("the Prowlarr URL must be an http or https address without \
                 credentials, a query, or a fragment"
                .into());
        }
        let mut api_key = HeaderValue::from_str(api_key)
            .map_err(|_| "the Prowlarr API key must be printable ASCII".to_owned())?;
        api_key.set_sensitive(true);
        let mut base_url = base_url.clone();
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        Ok(Self {
            // Prowlarr applies per-operation budgets without losing pool reuse.
            http: safe_http_client(None)?,
            origin: base_url.origin().ascii_serialization(),
            base_url,
            api_key,
            slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        })
    }

    /// One indexer-restricted (or unrestricted) search; `limit` is per request.
    /// `timeout` overrides the read budget and can shorten connect and pool waits.
    /// A GET attempt lasts at most four read budgets, even while progressing.
    pub async fn search(
        &self,
        query: &str,
        limit: &Magnitude,
        indexer_ids: &[Magnitude],
        categories: &[Magnitude],
        timeout: Option<Duration>,
    ) -> Result<ParsedRows<Release>, String> {
        let mut url = self.endpoint(SEARCH_PATH);
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("query", query)
                .append_pair("type", "search")
                .append_pair("limit", &limit.to_string());
            for id in indexer_ids {
                pairs.append_pair("indexerIds", &id.to_string());
            }
            for category in categories {
                pairs.append_pair("categories", &category.to_string());
            }
        }
        let payload = self
            .get_json(url, "searching", timeout)
            .await
            .map_err(|e| e.message)?;
        parse_search_for_indexers(&payload, indexer_ids)
    }

    /// Every indexer Prowlarr knows, enabled or not.
    /// Pass a five-second override for short discovery (as in the TUI).
    /// `None` uses the same budgets as a default search.
    pub async fn indexers(
        &self,
        timeout: Option<Duration>,
    ) -> Result<ParsedRows<IndexerRef>, String> {
        self.discover(timeout).await.map_err(|e| e.message)
    }

    async fn discover(
        &self,
        timeout: Option<Duration>,
    ) -> Result<ParsedRows<IndexerRef>, ProviderError> {
        let payload = self
            .get_json(self.endpoint(INDEXER_PATH), "listing indexers", timeout)
            .await?;
        parse_indexer_payload(&payload).map_err(ProviderError::invalid_data)
    }

    /// Searchable indexers, without a name filter. Unlike [`Self::indexers`],
    /// an empty or all-disabled listing is a classified discovery failure.
    pub async fn enabled_indexers(
        &self,
        timeout: Option<Duration>,
    ) -> Result<ParsedRows<IndexerRef>, ProviderError> {
        let mut targets = self.discover(timeout).await?;
        targets.rows.retain(|row| row.enabled);
        if targets.rows.is_empty() {
            return Err(ProviderError {
                kind: ProviderFailure::NoEnabledIndexers,
                message: format!(
                    "Prowlarr has no enabled indexers to search{}",
                    skipped_note(targets.skipped)
                ),
            });
        }
        Ok(targets)
    }

    /// Hand one release to Prowlarr. Never replayed; the body is never read.
    pub async fn grab(&self, release: &Release) -> Result<(), GrabError> {
        let Some((indexer_id, guid)) = release.grab_target() else {
            return Err(GrabError {
                outcome: GrabOutcome::NotSent,
                message: "release has no guid or indexerId".into(),
            });
        };
        let body = json!({"guid": guid, "indexerId": indexer_id});
        let url = self.endpoint(SEARCH_PATH);
        let (response, _permit) = self
            .send(None, || self.request(Method::POST, url.clone()).json(&body))
            .await
            .map_err(|failure| {
                let kind = failure.kind.name();
                if failure.unsent {
                    GrabError {
                        outcome: GrabOutcome::NotSent,
                        message: format!(
                            "could not connect to Prowlarr ({kind}); grab was not sent"
                        ),
                    }
                } else {
                    GrabError {
                        outcome: GrabOutcome::Unknown,
                        message: format!(
                            "no Prowlarr grab acknowledgment ({kind}); {UNKNOWN_GRAB}"
                        ),
                    }
                }
            })?;
        // Prowlarr acknowledges a grab with a successful status; dropping the
        // response unread closes the connection instead of waiting for a body.
        if response.status().is_success() {
            return Ok(());
        }
        let code = response.status().as_u16();
        Err(GrabError {
            outcome: if (400..500).contains(&code) && code != 408 {
                GrabOutcome::Rejected
            } else {
                GrabOutcome::Unknown
            },
            message: http_error_message(&response, "grabbing a release", true),
        })
    }

    fn endpoint(&self, path: &str) -> Url {
        let mut url = self.base_url.clone();
        let joined = format!("{}{path}", url.path());
        url.set_path(&joined);
        url
    }

    fn request(&self, method: Method, url: Url) -> RequestBuilder {
        self.http
            .request(method, url)
            .header("X-Api-Key", self.api_key.clone())
    }

    /// Send within the connection bound, retrying only failed connection setup.
    async fn send(
        &self,
        timeout: Option<Duration>,
        build: impl Fn() -> RequestBuilder,
    ) -> Result<(Response, OwnedSemaphorePermit), SendFailure> {
        let wait = timeout.map_or(POOL_TIMEOUT, |t| t.min(POOL_TIMEOUT));
        let permit = tokio::time::timeout(wait, self.slots.clone().acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(SendFailure {
                kind: TransportFailure::Timeout("PoolTimeout"),
                unsent: true,
            })?;
        // Reqwest only exposes the complete response head here. Its native
        // read timer has the same reach, but cannot vary per request. Bound
        // each attempt without using a total deadline that carries into the body.
        let head_budget = timeout.unwrap_or(REQUEST_TIMEOUT);
        let mut delays = CONNECT_RETRY_DELAYS.iter();
        loop {
            match tokio::time::timeout(head_budget, build().send()).await {
                Ok(Ok(response)) => return Ok((response, permit)),
                Ok(Err(error)) if error.is_connect() => match delays.next() {
                    Some(delay) => tokio::time::sleep(*delay).await,
                    None => {
                        return Err(SendFailure {
                            kind: transport_kind(&error),
                            unsent: true,
                        });
                    }
                },
                Ok(Err(error)) => {
                    return Err(SendFailure {
                        kind: transport_kind(&error),
                        unsent: error.is_builder(),
                    });
                }
                Err(_) => {
                    // The timeout may have elapsed after the request went out.
                    return Err(SendFailure {
                        kind: TransportFailure::Timeout("Timeout"),
                        unsent: false,
                    });
                }
            }
        }
    }

    async fn get_json(
        &self,
        url: Url,
        action: &str,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, ProviderError> {
        let unreachable = |failure: TransportFailure| ProviderError {
            kind: match failure {
                TransportFailure::Timeout(_) => ProviderFailure::Timeout,
                TransportFailure::Connection(_) => ProviderFailure::Connectivity,
            },
            message: format!(
                "cannot reach Prowlarr at {} ({})",
                self.origin,
                failure.name()
            ),
        };
        let (response, _permit) = self
            .send(timeout, || {
                self.request(Method::GET, url.clone())
                    .timeout(transport::transfer_budget(
                        timeout.unwrap_or(REQUEST_TIMEOUT),
                    ))
            })
            .await
            .map_err(|failure| unreachable(failure.kind))?;
        if !response.status().is_success() {
            return Err(ProviderError {
                kind: match response.status().as_u16() {
                    401 | 403 => ProviderFailure::Authentication,
                    408 | 504 => ProviderFailure::Timeout,
                    code => ProviderFailure::Http(code),
                },
                message: http_error_message(&response, action, false),
            });
        }
        // The permit stays held until the body is read or abandoned.
        let read_budget = timeout.unwrap_or(REQUEST_TIMEOUT);
        bounded_json(response, "Prowlarr", action, Some(read_budget))
            .await
            .map_err(|error| match error {
                BodyError::Transport(kind) => unreachable(kind),
                BodyError::Rejected(message) => ProviderError::invalid_data(message),
            })
    }
}

fn http_error_message(response: &Response, action: &str, grabbing: bool) -> String {
    let status = response.status();
    let code = status.as_u16();
    let redirect = matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    ) && response.headers().contains_key(LOCATION);
    let client_error = (400..500).contains(&code) && code != 408;
    let mut message = if redirect {
        format!(
            "Prowlarr redirected (HTTP {code}) while {action}; redirects are never followed \
             because the API key rides on every request — point PROWLARR_URL at the final \
             scheme, host, and URL base instead"
        )
    } else if grabbing && client_error {
        format!("Prowlarr rejected the grab (HTTP {code})")
    } else {
        format!("Prowlarr returned HTTP {code} while {action}")
    };
    match code {
        401 | 403 => message += "; check the Prowlarr API key",
        // Prowlarr caches results for ~30 minutes; a cached GUID can expire.
        404 if grabbing => {
            message +=
                "; the cached search result has likely expired — run the search again and re-grab"
        }
        404 => message += "; check PROWLARR_URL and Prowlarr’s URL base",
        400 | 500 if grabbing => {
            message += "; also verify that Prowlarr has an enabled Download Client"
        }
        _ => {}
    }
    // Server/gateway errors, a redirect, or a request timeout do not prove
    // that the POST had no side effect.
    if grabbing && !client_error {
        message += "; ";
        message += UNKNOWN_GRAB;
    }
    message
}

fn skipped_note(skipped: usize) -> String {
    match skipped {
        0 => String::new(),
        count => format!("; {}", invalid_rows_note("indexer", count)),
    }
}

/// Discover enabled indexers, then apply `--indexer` locally.
pub async fn search_targets(
    client: &ProwlarrClient,
    needle: Option<&str>,
    timeout: Option<Duration>,
) -> Result<ParsedRows<IndexerRef>, TargetError> {
    let Some(needle) = needle else {
        return client
            .enabled_indexers(timeout)
            .await
            .map_err(|e| TargetError::Prowlarr(e.message));
    };
    let discovery = client
        .indexers(timeout)
        .await
        .map_err(TargetError::Prowlarr)?;
    let note = skipped_note(discovery.skipped);
    let folded = casefold(needle);
    let matches: Vec<_> = discovery
        .rows
        .iter()
        .filter(|row| casefold(&row.name).contains(&folded))
        .collect();
    if matches.is_empty() {
        let mut names: Vec<&str> = discovery.rows.iter().map(|r| r.name.as_str()).collect();
        names.sort_unstable();
        let available = match names.join(", ") {
            names if names.is_empty() => "none configured".to_owned(),
            names => ellipsize(&names, MAX_INDEXER_LIST),
        };
        return Err(TargetError::Usage(format!(
            "no Prowlarr indexer name contains {}; available: {available}{note}",
            quoted(needle)
        )));
    }
    let enabled: Vec<IndexerRef> = matches
        .iter()
        .filter(|r| r.enabled)
        .map(|r| (*r).clone())
        .collect();
    if enabled.is_empty() {
        let names: Vec<&str> = matches.iter().map(|r| r.name.as_str()).collect();
        return Err(TargetError::Usage(format!(
            "every indexer matching {} is disabled in Prowlarr: {}{note}",
            quoted(needle),
            ellipsize(&names.join(", "), MAX_INDEXER_LIST)
        )));
    }
    Ok(ParsedRows {
        rows: enabled,
        skipped: discovery.skipped,
    })
}

/// A user-supplied string quoted the way the reference implementation shows it.
fn quoted(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c)
            }
            c if printable(c) => out.push(c),
            c if u32::from(c) <= 0xff => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c if u32::from(c) <= 0xffff => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push_str(&format!("\\U{:08x}", u32::from(c))),
        }
    }
    out.push(quote);
    out
}

// ── Per-indexer fan-out ──────────────────────────────────────────────
//
// One search per indexer instead of one across all of them: a slow or broken
// indexer then costs only its own rows, and a front end can show each
// indexer's rows as they land.

/// What to ask every indexer.
#[derive(Debug, Clone, Default)]
pub struct SearchRequest {
    pub query: String,
    /// Rows per indexer request.
    pub limit: Magnitude,
    pub categories: Vec<Magnitude>,
    /// Read budget per indexer; [`REQUEST_TIMEOUT`] when `None`.
    /// Can also shorten connect and pool waits.
    pub timeout: Option<Duration>,
}

/// One indexer's answer: its releases, or a credential-safe error.
#[derive(Debug, Clone)]
pub struct IndexerAnswer {
    pub indexer: IndexerRef,
    pub releases: Vec<Release>,
    pub error: Option<String>,
    pub skipped: usize,
}

/// The answers so far, merged in target order.
///
/// Releases concatenate in the order of `indexers`, not arrival order, so the
/// same answers always merge to the same list (`--sort prowlarr` and rank
/// ties depend on it). Deduplication across indexers is the results
/// pipeline's job.
#[derive(Debug, Clone, Default)]
pub struct MergedSearch {
    pub indexers: Vec<IndexerRef>,
    pub answers: Vec<IndexerAnswer>,
}

impl MergedSearch {
    pub fn new(indexers: Vec<IndexerRef>) -> Self {
        Self {
            indexers,
            answers: Vec::new(),
        }
    }

    fn position(&self, indexer: &IndexerRef) -> usize {
        self.indexers
            .iter()
            .position(|target| target.indexer_id == indexer.indexer_id)
            .unwrap_or(usize::MAX)
    }

    /// Insert `answer` at its target-order position, which is returned.
    pub fn add(&mut self, answer: IndexerAnswer) -> usize {
        let rank = self.position(&answer.indexer);
        let at = self
            .answers
            .partition_point(|existing| self.position(&existing.indexer) <= rank);
        self.answers.insert(at, answer);
        at
    }

    pub fn releases(&self) -> impl Iterator<Item = &Release> {
        self.answers.iter().flat_map(|answer| &answer.releases)
    }

    pub fn failures(&self) -> impl Iterator<Item = &IndexerAnswer> {
        self.answers.iter().filter(|answer| answer.error.is_some())
    }

    pub fn skipped_releases(&self) -> usize {
        self.answers.iter().map(|answer| answer.skipped).sum()
    }

    pub fn complete(&self) -> bool {
        self.answers.len() == self.indexers.len()
    }

    /// The search's error, only when every indexer failed.
    ///
    /// One shared cause (Prowlarr down, a bad key) keeps its own message;
    /// distinct causes are listed per indexer.
    pub fn all_failed(&self) -> Option<String> {
        let failures: Vec<_> = self.failures().collect();
        if failures.is_empty() || failures.len() < self.indexers.len() {
            return None;
        }
        let first = failures[0].error.clone().unwrap_or_default();
        if failures
            .iter()
            .all(|f| f.error.as_deref() == Some(first.as_str()))
        {
            return Some(first);
        }
        let causes: Vec<String> = failures
            .iter()
            .map(|f| format!("{}: {}", f.indexer.name, f.error.as_deref().unwrap_or("")))
            .collect();
        Some(format!(
            "every indexer search failed: {}",
            causes.join("; ")
        ))
    }
}

/// Answers from a fan-out, in arrival order.
///
/// Dropping it, or cancelling the token it was started with, stops queued
/// indexers from being requested and aborts the requests in flight.
pub struct SearchAnswers {
    answers: mpsc::Receiver<IndexerAnswer>,
    workers: JoinSet<()>,
    cancel: CancellationToken,
}

impl SearchAnswers {
    /// The next answer to land; `None` once every indexer answered or the
    /// search was cancelled.
    pub async fn next(&mut self) -> Option<IndexerAnswer> {
        let answer = tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            answer = self.answers.recv() => answer,
        };
        if answer.is_none() {
            self.cancel.cancel();
            self.workers.abort_all();
            while let Some(joined) = self.workers.join_next().await {
                if let Err(error) = joined
                    && error.is_panic()
                {
                    std::panic::resume_unwind(error.into_panic());
                }
            }
        }
        answer
    }
}

impl Drop for SearchAnswers {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Search every indexer concurrently, at most [`MAX_PARALLEL_SEARCHES`] at
/// once. Must be called within a Tokio runtime.
///
/// Cancelling `cancel` (for example when a newer search generation starts)
/// ends the stream, stops queued indexers, and aborts requests in flight.
pub fn search_each(
    client: &ProwlarrClient,
    indexers: &[IndexerRef],
    request: &SearchRequest,
    cancel: &CancellationToken,
) -> SearchAnswers {
    let cancel = cancel.child_token();
    let (sender, answers) = mpsc::channel(MAX_PARALLEL_SEARCHES);
    let mut workers = JoinSet::new();
    if !cancel.is_cancelled() {
        let pending = Arc::new(Mutex::new(
            indexers.iter().cloned().collect::<VecDeque<_>>(),
        ));
        let request = Arc::new(request.clone());
        for _ in 0..indexers.len().min(MAX_PARALLEL_SEARCHES) {
            workers.spawn(search_worker(
                client.clone(),
                pending.clone(),
                request.clone(),
                sender.clone(),
                cancel.clone(),
            ));
        }
    }
    SearchAnswers {
        answers,
        workers,
        cancel,
    }
}

async fn search_worker(
    client: ProwlarrClient,
    pending: Arc<Mutex<VecDeque<IndexerRef>>>,
    request: Arc<SearchRequest>,
    answers: mpsc::Sender<IndexerAnswer>,
    cancel: CancellationToken,
) {
    loop {
        let claimed = {
            let mut queue = pending.lock().unwrap_or_else(PoisonError::into_inner);
            if cancel.is_cancelled() {
                return;
            }
            queue.pop_front()
        };
        let Some(indexer) = claimed else { return };
        // Reserve before issuing the request: in-flight and unread answers
        // together fit one window, even when the consumer stops polling.
        let permit = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            permit = answers.reserve() => match permit {
                Ok(permit) => permit,
                Err(_) => return,
            },
        };
        let search = client.search(
            &request.query,
            &request.limit,
            std::slice::from_ref(&indexer.indexer_id),
            &request.categories,
            request.timeout,
        );
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            outcome = search => outcome,
        };
        let answer = match outcome {
            Ok(parsed) => IndexerAnswer {
                indexer,
                releases: parsed.rows,
                error: None,
                skipped: parsed.skipped,
            },
            Err(error) => IndexerAnswer {
                indexer,
                releases: Vec::new(),
                error: Some(error),
                skipped: 0,
            },
        };
        permit.send(answer);
    }
}

/// Wait for every indexer; fail only when all of them failed.
pub async fn search_all(
    client: &ProwlarrClient,
    indexers: &[IndexerRef],
    request: &SearchRequest,
) -> Result<MergedSearch, String> {
    search_each(client, indexers, request, &CancellationToken::new())
        .merge(indexers)
        .await
}

impl SearchAnswers {
    pub(crate) async fn merge(mut self, indexers: &[IndexerRef]) -> Result<MergedSearch, String> {
        let mut merged = MergedSearch::new(indexers.to_vec());
        while let Some(answer) = self.next().await {
            merged.add(answer);
        }
        match merged.all_failed() {
            Some(error) => Err(error),
            None => Ok(merged),
        }
    }
}
