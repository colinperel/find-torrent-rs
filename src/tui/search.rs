//! The search session: one state machine, its worker tasks, and the messages
//! the app feeds back to it.
//!
//! Every transition happens on the UI thread. Workers only post what they
//! learned (targets, one answer at a time, a failure), each tagged with the
//! search's generation; [`SearchController::handle`] drops a stale generation
//! without touching any state. Cancelling also stops the fan-out from starting
//! queued indexers and aborts requests in flight. The TVmaze lookup for the
//! query's show runs beside the search and joins the same generation's state
//! (or the restorable previous one) when it lands.

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};
use tokio_util::sync::CancellationToken;

use crate::airdates::{AirdatesError, ShowSchedule, fetch_optional_schedule, lookup_show};
use crate::client::{self, IndexerAnswer, ProwlarrClient};
use crate::models::{IndexerRef, Magnitude, ParsedRows, invalid_rows_note};
use crate::search::{ScheduleStatus, SearchSession};
use crate::tui::state::{
    AnalyzedAnswer, Failed, Idle, Loaded, SearchOutcome, SearchPhase, SearchRequest, Searching,
    SessionState,
};

/// Discovery is one small listing: five seconds caps every wait.
pub const INDEXER_RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);
/// Streamed replies after the first are painted together at most this often.
pub const SEARCH_DRAW_INTERVAL: Duration = Duration::from_millis(50);

/// A worker's message to the UI thread. Deliver every one to
/// [`SearchController::handle`] on that thread, in posting order.
pub enum SearchMessage {
    TargetsKnown {
        generation: u64,
        targets: ParsedRows<IndexerRef>,
    },
    Answered {
        generation: u64,
        answer: AnalyzedAnswer,
        /// Held until delivery or discard, including for stale generations.
        _slot: OwnedSemaphorePermit,
    },
    Completed {
        generation: u64,
    },
    LookupFailed {
        generation: u64,
        message: String,
    },
    AirdatesLanded {
        generation: u64,
        result: Result<Option<ShowSchedule>, AirdatesError>,
    },
    /// A worker of `generation` panicked; `handle` resumes the panic on the
    /// UI thread unless that search was cancelled, replaced or shut down.
    WorkerPanicked {
        generation: u64,
        panic: Box<dyn Any + Send>,
    },
}

impl fmt::Debug for SearchMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TargetsKnown {
                generation,
                targets,
            } => f
                .debug_struct("TargetsKnown")
                .field("generation", generation)
                .field("targets", &targets.rows.len())
                .finish(),
            Self::Answered {
                generation, answer, ..
            } => f
                .debug_struct("Answered")
                .field("generation", generation)
                .field("indexer", &answer.metadata.indexer.name)
                .field("releases", &answer.batch.len())
                .finish(),
            Self::Completed { generation } => f
                .debug_struct("Completed")
                .field("generation", generation)
                .finish(),
            Self::LookupFailed { generation, .. } => f
                .debug_struct("LookupFailed")
                .field("generation", generation)
                .finish_non_exhaustive(),
            Self::AirdatesLanded { generation, result } => f
                .debug_struct("AirdatesLanded")
                .field("generation", generation)
                .field("failed", &result.is_err())
                .finish_non_exhaustive(),
            Self::WorkerPanicked { generation, .. } => f
                .debug_struct("WorkerPanicked")
                .field("generation", generation)
                .finish_non_exhaustive(),
        }
    }
}

/// What a handled message changed; the app repaints accordingly.
#[derive(Debug)]
pub enum SearchUpdate {
    /// Targets resolved or an answer landed: still searching.
    Progressed,
    /// The search finished; the state is now `Loaded`.
    Landed { finished: Searching },
    /// Every indexer (or the target lookup) failed; the state is `Failed`.
    Failed { finished: Searching },
    /// TVmaze answered for the rows on screen: re-flag them in place.
    AirdatesLanded,
}

/// Sends a worker's message to the UI thread (for example, into the app's
/// event channel). Called from worker tasks; must not block.
pub type Post = Arc<dyn Fn(SearchMessage) + Send + Sync>;
pub type WorkerFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
/// Runs a worker future on a Tokio runtime.
pub type Spawn = Arc<dyn Fn(WorkerFuture) + Send + Sync>;

/// Spawn workers on `handle`'s runtime.
pub fn spawn_on(handle: tokio::runtime::Handle) -> Spawn {
    Arc::new(move |work| {
        handle.spawn(work);
    })
}

/// Whether a progressed search repaints now (`true`) or coalesces with the
/// next replies on [`SEARCH_DRAW_INTERVAL`] (`false`). Target resolution and
/// the first reply paint at once, as do the first releases after an empty or
/// failed earlier reply. `shown` is the outcome the rows were derived from.
pub fn paint_now(state: &Searching, shown: Option<&SearchOutcome>) -> bool {
    state.answered() <= 1
        || (shown.is_none_or(SearchOutcome::is_empty)
            && state.merged.as_ref().is_some_and(|m| m.has_releases()))
}

/// Owns the session state and the per-search workers.
pub struct SearchController {
    prowlarr: ProwlarrClient,
    limit: Magnitude,
    spawn: Spawn,
    post: Post,
    analysis: ReplyAnalysis,
    airdates_url: Option<String>,
    generation: u64,
    cancelled: CancellationToken,
    /// Aborts every worker, TVmaze included, when the session ends.
    shutdown: CancellationToken,
    /// Running TVmaze lookups, stopped once their generation can no longer
    /// take the answer.
    airdates: Vec<(u64, CancellationToken)>,
    clock: Box<dyn Fn() -> Instant + Send>,
    state: SessionState,
}

impl SearchController {
    /// `airdates_url` is the TVmaze base, or `None` when air dates are off
    /// (Up Next's controller reuses the schedule it already has).
    pub fn new(
        prowlarr: ProwlarrClient,
        limit: Magnitude,
        initial: SearchRequest,
        spawn: Spawn,
        post: Post,
        airdates_url: Option<String>,
    ) -> Self {
        let lookup = airdates_url.is_some();
        Self {
            prowlarr,
            limit,
            spawn,
            post,
            analysis: ReplyAnalysis {
                slots: Arc::new(Semaphore::new(2)),
                prepare: Arc::new(move |answer, request, stop| {
                    AnalyzedAnswer::prepare(
                        answer,
                        request.episode_target.as_ref(),
                        lookup.then_some(&request.query),
                        || stop.is_cancelled(),
                    )
                }),
            },
            airdates_url,
            generation: 0,
            cancelled: CancellationToken::new(),
            shutdown: CancellationToken::new(),
            airdates: Vec::new(),
            clock: Box::new(Instant::now),
            state: SessionState::Idle(Idle { request: initial }),
        }
    }

    /// The monotonic clock for `since`/`phase_started`; replaceable in tests.
    #[cfg(test)]
    pub fn set_clock(&mut self, clock: Box<dyn Fn() -> Instant + Send>) {
        self.clock = clock;
    }

    // ── derived predicates ───────────────────────────────────────────

    pub fn state(&self) -> &SessionState {
        &self.state
    }

    /// The request the controls show: pending, failed, or applied.
    pub fn request(&self) -> &SearchRequest {
        self.state.request()
    }

    /// The response whose rows are on screen (partial while searching).
    pub fn outcome(&self) -> Option<SearchOutcome> {
        self.state.outcome()
    }

    pub fn searching(&self) -> Option<&Searching> {
        match &self.state {
            SessionState::Searching(state) => Some(state),
            _ => None,
        }
    }

    pub fn failed(&self) -> Option<&Failed> {
        match &self.state {
            SessionState::Failed(state) => Some(state),
            _ => None,
        }
    }

    pub fn on_splash(&self) -> bool {
        matches!(self.state, SessionState::Idle(_))
    }

    /// The indexers an `--indexer` needle matched, for the header.
    pub fn matched_indexers(&self) -> Option<&[IndexerRef]> {
        match &self.state {
            SessionState::Searching(state) => state.matched_indexers.as_deref(),
            SessionState::Loaded(state) => state.outcome.matched_indexers.as_deref(),
            _ => None,
        }
    }

    // ── transitions ──────────────────────────────────────────────────

    /// Start `request`, superseding any search in flight. The app treats
    /// the return as the oracle's `search_started`.
    pub fn start(&mut self, request: SearchRequest) -> &Searching {
        let previous = match &self.state {
            SessionState::Loaded(loaded) => Some(loaded.clone()),
            state => state.previous().cloned(),
        };
        self.cancelled.cancel();
        self.cancelled = self.shutdown.child_token();
        self.generation += 1;
        let generation = self.generation;
        let now = (self.clock)();
        let phase = if request.indexer.is_some() {
            SearchPhase::Resolving
        } else {
            SearchPhase::Searching
        };
        self.transition(SessionState::Searching(Searching {
            request: request.clone(),
            generation,
            phase,
            since: now,
            phase_started: now,
            previous,
            merged: None,
            matched_indexers: None,
            schedule: ScheduleStatus::NotRequested,
            other_episodes: 0,
        }));
        self.launch(
            generation,
            search_worker(
                self.prowlarr.clone(),
                request.clone(),
                self.limit.clone(),
                generation,
                self.cancelled.clone(),
                self.post.clone(),
                self.analysis.clone(),
            ),
        );
        if self.airdates_url.is_some()
            && let Some(show) = lookup_show(&request.query, &[])
        {
            self.start_airdates(show);
        }
        match &self.state {
            SessionState::Searching(searching) => searching,
            _ => unreachable!("start just installed a search"),
        }
    }

    /// The query and several replies can name the same show. Claim the
    /// lookup before launching it, even if it will fail or find no match.
    fn start_airdates(&mut self, show: String) {
        let (Some(url), SessionState::Searching(searching)) = (&self.airdates_url, &mut self.state)
        else {
            return;
        };
        if !matches!(searching.schedule, ScheduleStatus::NotRequested) {
            return;
        }
        searching.schedule = ScheduleStatus::Pending;
        let generation = searching.generation;
        let url = url.clone();
        let stop = self.shutdown.child_token();
        self.airdates.push((generation, stop.clone()));
        let post = self.post.clone();
        self.launch(generation, async move {
            let lookup = fetch_optional_schedule(&url, &show);
            let result = tokio::select! {
                biased;
                () = stop.cancelled() => return,
                result = lookup => result,
            };
            post(SearchMessage::AirdatesLanded { generation, result });
        });
    }

    /// Install `state`, the only way the session changes state, and stop
    /// the TVmaze lookups whose answer it would no longer take: a replaced
    /// search's, or a result that can no longer be shown or restored.
    fn transition(&mut self, state: SessionState) {
        self.state = state;
        self.prune_airdates();
    }

    fn prune_airdates(&mut self) {
        let state = &self.state;
        self.airdates.retain(|(generation, stop)| {
            let joins = takes_airdates(state, *generation);
            if !joins {
                stop.cancel();
            }
            joins
        });
    }

    /// Run `work` as its own task so a panic reaches the UI thread instead
    /// of leaving the session searching forever.
    fn launch(&self, generation: u64, work: impl Future<Output = ()> + Send + 'static) {
        let post = self.post.clone();
        (self.spawn)(Box::pin(async move {
            if let Err(error) = tokio::spawn(work).await
                && error.is_panic()
            {
                post(SearchMessage::WorkerPanicked {
                    generation,
                    panic: error.into_panic(),
                });
            }
        }));
    }

    /// Esc on a pending search: back to the applied rows, or the splash.
    /// Rows that already streamed in belong to the cancelled request and go
    /// with it. `None` (and unchanged) when nothing is searching.
    pub fn cancel(&mut self) -> Option<&SessionState> {
        let SessionState::Searching(searching) = &self.state else {
            return None;
        };
        let restored = match &searching.previous {
            Some(previous) => SessionState::Loaded(previous.clone()),
            None => SessionState::Idle(Idle {
                request: searching.request.clone(),
            }),
        };
        self.cancelled.cancel();
        self.generation += 1;
        self.transition(restored);
        Some(&self.state)
    }

    /// True when the currently displayed loaded results originated from Up Next.
    pub fn is_from_up_next(&self) -> bool {
        matches!(&self.state, SessionState::Loaded(loaded) if loaded.from_up_next)
    }

    /// Open a completed Up Next result without starting another request.
    pub fn show_cached(&mut self, outcome: SearchOutcome) -> &Loaded {
        self.cancelled.cancel();
        self.generation += 1;
        self.transition(SessionState::Loaded(Loaded {
            outcome,
            generation: self.generation,
            from_up_next: true,
        }));
        match &self.state {
            SessionState::Loaded(loaded) => loaded,
            _ => unreachable!("show_cached just installed a result"),
        }
    }

    /// Esc on a failed search with earlier results: back to those.
    pub fn dismiss_failure(&mut self) -> Option<&Loaded> {
        let previous = self.failed()?.previous.clone()?;
        self.generation += 1;
        self.transition(SessionState::Loaded(previous));
        match &self.state {
            SessionState::Loaded(loaded) => Some(loaded),
            _ => None,
        }
    }

    /// Stop every worker and ignore their later messages.
    pub fn shutdown(&mut self) {
        self.shutdown.cancel();
        self.cancelled.cancel();
        self.generation += 1;
        self.airdates.clear();
    }

    fn is_shut_down(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    /// Whether `generation`'s workers still matter: its search is the
    /// newest, or its rows are shown or restorable. Their faults surface;
    /// a cancelled, replaced or shut-down search's do not.
    fn is_live(&self, generation: u64) -> bool {
        !self.is_shut_down()
            && (generation == self.generation || takes_airdates(&self.state, generation))
    }

    // ── messages (UI thread) ─────────────────────────────────────────
    //
    // A worker's early exit is not the decision: a newer search can start
    // between its check and this delivery, so every message is re-checked.

    fn current(&mut self, generation: u64) -> Option<&mut Searching> {
        if self.is_shut_down() || generation != self.generation {
            return None;
        }
        match &mut self.state {
            SessionState::Searching(searching) if searching.generation == generation => {
                Some(searching)
            }
            _ => None,
        }
    }

    /// Apply one worker message. `None` when it was stale or changed nothing
    /// on screen.
    pub fn handle(&mut self, message: SearchMessage) -> Option<SearchUpdate> {
        match message {
            SearchMessage::TargetsKnown {
                generation,
                targets,
            } => {
                let now = (self.clock)();
                self.current(generation)?.targets_known(targets, now);
                Some(SearchUpdate::Progressed)
            }
            SearchMessage::Answered {
                generation, answer, ..
            } => self.answered(generation, answer),
            SearchMessage::Completed { generation } => self.completed(generation),
            SearchMessage::LookupFailed {
                generation,
                message,
            } => {
                let finished = self.current(generation)?.clone();
                Some(self.fail(finished, message))
            }
            SearchMessage::AirdatesLanded { generation, result } => {
                self.airdates_landed(generation, result.into())
            }
            SearchMessage::WorkerPanicked { generation, panic } => {
                if self.is_live(generation) {
                    std::panic::resume_unwind(panic);
                }
                None
            }
        }
    }

    fn answered(&mut self, generation: u64, mut answer: AnalyzedAnswer) -> Option<SearchUpdate> {
        let searching = self.current(generation)?;
        let merged = searching.merged.as_mut()?;
        searching.other_episodes += answer.other_episodes;
        let show = answer.show.take();
        merged.add(answer);
        if let Some(show) = show {
            self.start_airdates(show);
        }
        Some(SearchUpdate::Progressed)
    }

    fn completed(&mut self, generation: u64) -> Option<SearchUpdate> {
        let searching = self.current(generation)?;
        let merged = searching.merged.as_ref()?;
        if let Some(error) = merged.all_failed() {
            let mut message = error.to_string();
            if merged.issues.skipped_indexers > 0 {
                message += "; ";
                message += &invalid_rows_note("indexer", merged.issues.skipped_indexers);
            }
            let finished = searching.clone();
            return Some(self.fail(finished, message));
        }
        let finished = searching.clone();
        let outcome = finished.outcome().unwrap_or_else(|| {
            let mut outcome = SearchOutcome::new(finished.request.clone(), Vec::new(), None);
            outcome.matched_indexers = finished.matched_indexers.clone();
            outcome.status.schedule = finished.schedule.clone();
            outcome.status.indexers = merged.issues.clone();
            outcome
        });
        self.transition(SessionState::Loaded(Loaded {
            outcome,
            generation: finished.generation,
            from_up_next: false,
        }));
        Some(SearchUpdate::Landed { finished })
    }

    fn fail(&mut self, finished: Searching, error: String) -> SearchUpdate {
        self.transition(SessionState::Failed(Failed {
            request: finished.request.clone(),
            error,
            previous: finished.previous.clone(),
        }));
        SearchUpdate::Failed { finished }
    }

    /// Join the running, landed, or restorable search of this generation.
    fn airdates_landed(
        &mut self,
        generation: u64,
        schedule: ScheduleStatus,
    ) -> Option<SearchUpdate> {
        if self.is_shut_down() {
            return None;
        }
        match &mut self.state {
            SessionState::Searching(state) if state.generation == generation => {
                state.schedule = schedule;
                Some(SearchUpdate::AirdatesLanded)
            }
            SessionState::Loaded(state) if state.generation == generation => {
                state.outcome.status.schedule = schedule;
                Some(SearchUpdate::AirdatesLanded)
            }
            SessionState::Searching(Searching {
                previous: Some(previous),
                ..
            })
            | SessionState::Failed(Failed {
                previous: Some(previous),
                ..
            }) if previous.generation == generation => {
                // Only the saved response changed, not the displayed rows.
                previous.outcome.status.schedule = schedule;
                None
            }
            _ => None,
        }
    }
}

/// Whether a TVmaze answer for `generation` would join `state`: its own
/// search, running or landed, or the result Esc restores.
fn takes_airdates(state: &SessionState, generation: u64) -> bool {
    match state {
        SessionState::Searching(state) => {
            state.generation == generation
                || state
                    .previous
                    .as_ref()
                    .is_some_and(|p| p.generation == generation)
        }
        SessionState::Loaded(state) => state.generation == generation,
        SessionState::Failed(state) => state
            .previous
            .as_ref()
            .is_some_and(|p| p.generation == generation),
        SessionState::Idle(_) => false,
    }
}

/// Shared by every generation of a controller. Allow a batch in analysis
/// alongside a queued batch, without limiting delivery of control messages.
#[derive(Clone)]
struct ReplyAnalysis {
    slots: Arc<Semaphore>,
    prepare: Analyze,
}

type Analyze = Arc<
    dyn Fn(IndexerAnswer, &SearchRequest, &CancellationToken) -> Option<AnalyzedAnswer>
        + Send
        + Sync,
>;

/// One reply at a time per search, bounded across cancelled generations and
/// Up Next. A detached CPU thread (not spawn_blocking) cannot hold up Tokio
/// shutdown. It keeps the permit until it observes cancellation between rows.
async fn analyze_reply(
    analyze: Analyze,
    answer: IndexerAnswer,
    request: Arc<SearchRequest>,
    cancelled: &CancellationToken,
) -> std::io::Result<Option<AnalyzedAnswer>> {
    static SLOTS: Semaphore = Semaphore::const_new(2);
    let permit = tokio::select! {
        biased;
        () = cancelled.cancelled() => return Ok(None),
        permit = SLOTS.acquire() => permit.expect("analysis semaphore never closes"),
    };
    let stop = cancelled.clone();
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("release-analysis".into())
        .spawn(move || {
            let _permit = permit;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                analyze(answer, &request, &stop)
            }));
            let _ = tx.send(result);
        })?;
    tokio::select! {
        biased;
        () = cancelled.cancelled() => Ok(None),
        result = rx => match result.expect("analysis thread sends its result") {
            Ok(answer) => Ok(answer),
            Err(panic) => std::panic::resume_unwind(panic),
        },
    }
}

async fn search_worker(
    prowlarr: ProwlarrClient,
    request: SearchRequest,
    limit: Magnitude,
    generation: u64,
    cancelled: CancellationToken,
    post: Post,
    analysis: ReplyAnalysis,
) {
    let lookup = SearchSession::discover(
        &prowlarr,
        request.indexer.as_deref(),
        client::SearchRequest {
            query: request.query.clone(),
            limit,
            categories: request.categories.clone().unwrap_or_default(),
            timeout: None,
        },
        Some(INDEXER_RESOLVE_TIMEOUT),
    );
    let resolved = tokio::select! {
        biased;
        () = cancelled.cancelled() => return,
        resolved = lookup => resolved,
    };
    let session = match resolved {
        Ok(session) => session,
        Err(error) => {
            if !cancelled.is_cancelled() {
                post(SearchMessage::LookupFailed {
                    generation,
                    message: error.to_string(),
                });
            }
            return;
        }
    };
    let (targets, mut answers) = session.stream(&cancelled);
    post(SearchMessage::TargetsKnown {
        generation,
        targets,
    });
    let request = Arc::new(request);
    while let Some(answer) = answers.next().await {
        let slot = tokio::select! {
            biased;
            () = cancelled.cancelled() => return,
            slot = analysis.slots.clone().acquire_owned() => slot.expect("reply semaphore never closes"),
        };
        match analyze_reply(
            analysis.prepare.clone(),
            answer,
            request.clone(),
            &cancelled,
        )
        .await
        {
            Ok(Some(answer)) => post(SearchMessage::Answered {
                generation,
                answer,
                _slot: slot,
            }),
            Ok(None) => return,
            Err(_) => {
                post(SearchMessage::LookupFailed {
                    generation,
                    message: "cannot start release analysis".into(),
                });
                return;
            }
        }
    }
    if !cancelled.is_cancelled() {
        post(SearchMessage::Completed { generation });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::RawQuery;
    use axum::routing::get;
    use serde_json::{Value, json};
    use tokio::sync::{Notify, mpsc, watch};
    use tokio::task::JoinHandle;
    use url::Url;

    use super::*;
    use crate::airdates::Episode;
    use crate::models::Release;
    use crate::titles::EpisodeTarget;

    const KEY: &str = "fake-test-key";
    const PROMPT: Duration = Duration::from_secs(10);

    fn release(title: &str, indexer_id: u64) -> Release {
        Release::from_payload(&release_payload(title, indexer_id)).expect("valid fixture")
    }

    fn release_payload(title: &str, indexer_id: u64) -> Value {
        json!({"title": title, "indexer": format!("Fixture {indexer_id}"), "protocol": "torrent",
               "guid": format!("guid-{title}"), "indexerId": indexer_id, "seeders": 10})
    }

    fn indexer(id: u64) -> IndexerRef {
        IndexerRef {
            indexer_id: id.into(),
            name: format!("Fixture {id}"),
            enabled: true,
        }
    }

    fn schedule() -> ShowSchedule {
        let day = time::macros::date!(2026 - 01 - 01);
        ShowSchedule::new(
            "Fixture Show",
            BTreeMap::from([(Episode::new(1, 1), day)]),
            None,
            BTreeSet::new(),
        )
    }

    /// A controller whose workers never run: messages are fed by hand.
    fn offline(airdates: bool) -> SearchController {
        let url = Url::parse("http://127.0.0.1:9/").unwrap_or_else(|_| unreachable!());
        let prowlarr = ProwlarrClient::new(&url, KEY).unwrap_or_else(|_| unreachable!());
        SearchController::new(
            prowlarr,
            100u64.into(),
            SearchRequest::new("Fixture Show", false, None, None),
            Arc::new(|_| {}),
            Arc::new(|_| {}),
            airdates.then(|| "http://127.0.0.1:9/".to_owned()),
        )
    }

    fn raw_answer(id: u64, titles: &[&str]) -> IndexerAnswer {
        IndexerAnswer {
            indexer: indexer(id),
            releases: titles.iter().map(|t| release(t, id)).collect(),
            error: None,
            skipped: 0,
        }
    }

    fn answer(id: u64, titles: &[&str]) -> AnalyzedAnswer {
        AnalyzedAnswer::prepare(raw_answer(id, titles), None, Some("Fixture Show"), || false)
            .unwrap()
    }

    fn failure(id: u64, error: &str) -> AnalyzedAnswer {
        let answer = IndexerAnswer {
            indexer: indexer(id),
            releases: Vec::new(),
            error: Some(client::ProviderError::invalid_data(error.into())),
            skipped: 0,
        };
        AnalyzedAnswer::prepare(answer, None, None, || false).unwrap()
    }

    fn answered_message(generation: u64, answer: AnalyzedAnswer) -> SearchMessage {
        SearchMessage::Answered {
            generation,
            answer,
            _slot: Arc::new(Semaphore::new(1)).try_acquire_owned().unwrap(),
        }
    }

    fn targets_for(generation: u64, ids: &[u64], skipped: usize) -> SearchMessage {
        SearchMessage::TargetsKnown {
            generation,
            targets: ParsedRows {
                rows: ids.iter().map(|&id| indexer(id)).collect(),
                skipped,
            },
        }
    }

    fn titles(outcome: &SearchOutcome) -> Vec<&str> {
        outcome.releases().map(|r| r.title.as_str()).collect()
    }

    /// Search to `Loaded` with one answer.
    fn land(controller: &mut SearchController, query: &str, title: &str) -> u64 {
        let generation = controller
            .start(SearchRequest::new(query, false, None, None))
            .generation;
        let feed = [
            targets_for(generation, &[1], 0),
            answered_message(generation, answer(1, &[title])),
            SearchMessage::Completed { generation },
        ];
        for message in feed {
            assert!(controller.handle(message).is_some());
        }
        generation
    }

    #[test]
    fn streamed_answers_stage_paints_then_land_in_target_order() {
        let mut controller = offline(false);
        let base = Instant::now();
        let ticks = Arc::new(AtomicUsize::new(0));
        let clock = ticks.clone();
        controller.set_clock(Box::new(move || {
            base + Duration::from_secs(clock.fetch_add(1, Ordering::SeqCst) as u64)
        }));
        let mut request = SearchRequest::new("Fixture", false, Some("fix".into()), None);
        request.categories = Some(vec![5000u64.into()]);
        let searching = controller.start(request);
        let generation = searching.generation;
        assert_eq!(searching.phase, SearchPhase::Resolving);
        assert!(searching.outcome().is_none() && controller.outcome().is_none());
        let message = targets_for(generation, &[1, 2, 3], 1);
        assert!(matches!(
            controller.handle(message),
            Some(SearchUpdate::Progressed)
        ));
        let searching = controller
            .searching()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        assert_eq!(searching.phase, SearchPhase::Searching);
        assert!(searching.phase_started > searching.since);
        assert_eq!(controller.matched_indexers().map(<[_]>::len), Some(3));
        assert!(paint_now(&searching, None));

        let answered = |id, titles: &[&str]| answered_message(generation, answer(id, titles));
        controller.handle(answered_message(generation, failure(2, "boom")));
        let shown = controller.outcome();
        controller.handle(answered(3, &["C1"]));
        let searching = controller
            .searching()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        // The first releases after an empty reply paint at once…
        assert!(paint_now(&searching, shown.as_ref()));
        let shown = controller.outcome();
        controller.handle(answered(1, &["A1", "A2"]));
        let searching = controller
            .searching()
            .cloned()
            .unwrap_or_else(|| unreachable!());
        // …later replies coalesce.
        assert!(!paint_now(&searching, shown.as_ref()));
        let partial = controller.outcome().unwrap_or_else(|| unreachable!());
        assert_eq!(titles(&partial), ["A1", "A2", "C1"]);
        assert_eq!(partial.status.indexers.failures.len(), 1);
        assert_eq!(
            (
                partial.target_count,
                partial.status.indexers.skipped_indexers
            ),
            (3, 1)
        );

        let landed = controller.handle(SearchMessage::Completed { generation });
        assert!(
            matches!(landed, Some(SearchUpdate::Landed { ref finished }) if finished.generation == generation)
        );
        let SessionState::Loaded(loaded) = controller.state() else {
            unreachable!("landed")
        };
        assert_eq!(titles(&loaded.outcome), ["A1", "A2", "C1"]);
        // Landing shares the streamed listings: same identities, no copies.
        assert!(loaded.outcome.same_listings(&partial));
    }

    #[test]
    fn stale_generations_and_shutdown_never_touch_state() {
        let mut controller = offline(false);
        let first = controller
            .start(SearchRequest::new("first", false, None, None))
            .generation;
        let pending = controller
            .start(SearchRequest::new("other", false, None, None))
            .generation;
        assert!(controller.handle(targets_for(pending, &[1], 0)).is_some());
        for message in [
            targets_for(first, &[1], 0),
            answered_message(first, answer(1, &["Stale"])),
            SearchMessage::Completed { generation: first },
            SearchMessage::LookupFailed {
                generation: first,
                message: "boom".into(),
            },
        ] {
            assert!(controller.handle(message).is_none());
        }
        let searching = controller.searching().unwrap_or_else(|| unreachable!());
        assert_eq!((searching.generation, searching.answered()), (pending, 0));

        controller.shutdown();
        for message in [
            SearchMessage::Completed {
                generation: pending,
            },
            SearchMessage::LookupFailed {
                generation: pending,
                message: "boom".into(),
            },
            SearchMessage::AirdatesLanded {
                generation: pending,
                result: Ok(Some(schedule())),
            },
            SearchMessage::WorkerPanicked {
                generation: pending,
                panic: Box::new("late"),
            },
        ] {
            assert!(controller.handle(message).is_none());
        }
        let searching = controller.searching().unwrap_or_else(|| unreachable!());
        assert!(searching.schedule.available().is_none());
    }

    #[test]
    fn a_settled_lookup_is_not_restarted_by_later_episode_evidence() {
        for result in [Ok(None), Err(AirdatesError::RateLimited)] {
            let mut controller = offline(true);
            let generation = controller
                .start(SearchRequest::new("Fixture Show", false, None, None))
                .generation;
            controller.handle(targets_for(generation, &[1, 2], 0));
            controller.handle(answered_message(
                generation,
                answer(1, &["Fixture.Show.S01E01"]),
            ));
            let pending = controller.outcome().unwrap();
            assert!(matches!(pending.status.schedule, ScheduleStatus::Pending));

            let expected_error = result.clone().err();
            controller.handle(SearchMessage::AirdatesLanded { generation, result });
            controller.handle(answered_message(
                generation,
                answer(2, &["Fixture.Show.S01E02"]),
            ));
            controller.handle(SearchMessage::Completed { generation });
            let landed = controller.outcome().unwrap();
            assert_eq!(landed.len(), 2);
            assert_eq!(controller.airdates.len(), 1);
            assert_eq!(landed.status.schedule.failure(), expected_error.as_ref());
            assert_eq!(landed.status.incomplete(), expected_error.is_some());
            if expected_error.is_none() {
                assert!(matches!(landed.status.schedule, ScheduleStatus::NoMatch));
            }
        }
    }

    #[test]
    fn late_airdates_join_only_their_own_generation() {
        // Restored after Esc on a pending replacement, and after a failure.
        for restore in ["cancel", "failure"] {
            let mut controller = offline(false);
            let first = land(
                &mut controller,
                "Fixture Show S01E01",
                "Fixture.Show.S01E01",
            );
            let generation = controller
                .start(SearchRequest::new("movie", false, None, None))
                .generation;
            if restore == "failure" {
                controller.handle(SearchMessage::LookupFailed {
                    generation,
                    message: "Prowlarr returned HTTP 500 while listing indexers".into(),
                });
                assert!(controller.failed().is_some());
            }
            let late = SearchMessage::AirdatesLanded {
                generation: first,
                result: Ok(Some(schedule())),
            };
            // The saved response changed; the screen did not.
            assert!(controller.handle(late).is_none());
            assert!(controller.outcome().is_none());
            let restored = if restore == "cancel" {
                controller.cancel().and_then(SessionState::outcome)
            } else {
                controller
                    .dismiss_failure()
                    .map(|loaded| loaded.outcome.clone())
            };
            let restored = restored.unwrap_or_else(|| unreachable!());
            assert_eq!(restored.request.query, "Fixture Show S01E01");
            assert!(restored.schedule().is_some());
        }

        // A replaced search's late answer never reaches the new results.
        let mut controller = offline(false);
        let first = controller
            .start(SearchRequest::new("Fixture Show S01E05", false, None, None))
            .generation;
        land(&mut controller, "movie", "Movie.2024");
        let late = SearchMessage::AirdatesLanded {
            generation: first,
            result: Err(AirdatesError::RateLimited),
        };
        assert!(controller.handle(late).is_none());
        let outcome = controller.outcome().unwrap_or_else(|| unreachable!());
        assert!(matches!(
            outcome.status.schedule,
            ScheduleStatus::NotRequested
        ));

        // Its own search, running or landed, re-flags rows in place.
        let generation = controller
            .start(SearchRequest::new("again", false, None, None))
            .generation;
        let landed = SearchMessage::AirdatesLanded {
            generation,
            result: Err(AirdatesError::RateLimited),
        };
        assert!(matches!(
            controller.handle(landed),
            Some(SearchUpdate::AirdatesLanded)
        ));
        let generation = land(&mut controller, "landed", "Landed.2024");
        let landed = SearchMessage::AirdatesLanded {
            generation,
            result: Ok(Some(schedule())),
        };
        assert!(matches!(
            controller.handle(landed),
            Some(SearchUpdate::AirdatesLanded)
        ));
        assert!(controller.outcome().is_some_and(|o| o.schedule().is_some()));
    }

    #[test]
    fn every_failure_fails_the_search_and_esc_restores_the_applied_rows() {
        let mut controller = offline(false);
        assert!(controller.cancel().is_none() && controller.dismiss_failure().is_none());
        // A cancelled first search keeps its request on the splash.
        controller.start(SearchRequest::new("typed", false, None, None));
        let restored = controller.cancel().map(SessionState::request).cloned();
        assert_eq!(restored.map(|r| r.query), Some("typed".into()));
        assert!(controller.on_splash());

        land(&mut controller, "applied", "Applied.2024");
        let generation = controller
            .start(SearchRequest::new("replacement", false, None, None))
            .generation;
        controller.handle(targets_for(generation, &[1, 2], 2));
        for id in [1, 2] {
            controller.handle(answered_message(
                generation,
                failure(id, "Prowlarr returned HTTP 500 while searching"),
            ));
        }
        let failed = controller.handle(SearchMessage::Completed { generation });
        assert!(matches!(failed, Some(SearchUpdate::Failed { .. })));
        let state = controller.failed().unwrap_or_else(|| unreachable!());
        assert_eq!(
            state.error,
            "Prowlarr returned HTTP 500 while searching; skipped 2 invalid indexer rows"
        );
        assert_eq!(state.request.query, "replacement");
        let previous = controller
            .dismiss_failure()
            .map(|l| l.outcome.request.query.clone());
        assert_eq!(previous.as_deref(), Some("applied"));
    }

    #[test]
    fn episode_target_keeps_exact_listings_and_counts_the_rest() {
        let mut controller = offline(false);
        let mut request = SearchRequest::new("Fixture Show S01E02", false, None, None);
        request.episode_target = Some(EpisodeTarget {
            series: vec!["fixture".into(), "show".into()],
            season: 1,
            episode: 2,
        });
        let generation = controller.start(request).generation;
        controller.handle(targets_for(generation, &[1], 0));
        controller.handle(answered_message(
            generation,
            AnalyzedAnswer::prepare(
                raw_answer(
                    1,
                    &[
                        "Fixture.Show.S01E02.1080p",
                        "Fixture.Show.S01E03.1080p",
                        "Other.Show.S01E02.1080p",
                        "Fixture.Show.S01.1080p",
                    ],
                ),
                controller.request().episode_target.as_ref(),
                None,
                || false,
            )
            .unwrap(),
        ));
        controller.handle(SearchMessage::Completed { generation });
        let outcome = controller.outcome().unwrap_or_else(|| unreachable!());
        assert_eq!(titles(&outcome), ["Fixture.Show.S01E02.1080p"]);
        assert_eq!(outcome.other_episodes, 3);

        // Up Next hands over its cached result without a request.
        let mut cached = outcome;
        cached.status.schedule = ScheduleStatus::Available(schedule());
        let loaded = controller.show_cached(cached);
        assert!(loaded.generation > generation && loaded.outcome.schedule().is_some());
    }

    fn panics(controller: &mut SearchController, generation: u64) -> bool {
        let message = SearchMessage::WorkerPanicked {
            generation,
            panic: Box::new("worker bug"),
        };
        let caught =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| controller.handle(message)));
        match caught {
            Ok(update) => {
                assert!(update.is_none());
                false
            }
            Err(payload) => {
                assert_eq!(payload.downcast_ref::<&str>(), Some(&"worker bug"));
                true
            }
        }
    }

    #[test]
    fn only_a_live_search_s_worker_panic_unwinds_the_ui_thread() {
        let mut controller = offline(false);
        let cancelled = controller
            .start(SearchRequest::new("cancelled", false, None, None))
            .generation;
        assert!(panics(&mut controller, cancelled));
        controller.cancel();
        assert!(!panics(&mut controller, cancelled));

        let shown = land(&mut controller, "shown", "Shown.2024");
        assert!(panics(&mut controller, shown));
        let replaced = controller
            .start(SearchRequest::new("replaced", false, None, None))
            .generation;
        let current = controller
            .start(SearchRequest::new("current", false, None, None))
            .generation;
        assert!(!panics(&mut controller, replaced));
        assert!(panics(&mut controller, current));
        // The restorable rows' TVmaze lookup still matters.
        assert!(panics(&mut controller, shown));
        controller.handle(SearchMessage::LookupFailed {
            generation: current,
            message: "boom".into(),
        });
        assert!(panics(&mut controller, current) && panics(&mut controller, shown));
        controller.dismiss_failure();
        assert!(!panics(&mut controller, current) && panics(&mut controller, shown));

        controller.shutdown();
        assert!(!panics(&mut controller, shown));
    }

    #[test]
    fn a_landed_replacement_stops_the_lookup_of_the_rows_it_replaced() {
        let mut controller = offline(true);
        let held = |controller: &SearchController| -> Vec<(u64, bool)> {
            let lookups = controller.airdates.iter();
            lookups.map(|(g, stop)| (*g, stop.is_cancelled())).collect()
        };
        // A's lookup is still held when B starts: A stays restorable.
        let a = land(
            &mut controller,
            "Fixture Show S01E01",
            "Fixture.Show.S01E01",
        );
        let a_stop = controller.airdates[0].1.clone();
        let b = controller
            .start(SearchRequest::new("Fixture Show S01E02", false, None, None))
            .generation;
        assert_eq!(held(&controller), [(a, false), (b, false)]);
        // B lands: nothing can restore A any more, so its lookup stops.
        let feed = [
            targets_for(b, &[1], 0),
            answered_message(b, answer(1, &["Fixture.Show.S01E02"])),
            SearchMessage::Completed { generation: b },
        ];
        for message in feed {
            assert!(controller.handle(message).is_some());
        }
        assert!(a_stop.is_cancelled());
        assert_eq!(held(&controller), [(b, false)]);
        // A late A answer is ignored; B's own still re-flags its rows.
        let late = |generation| SearchMessage::AirdatesLanded {
            generation,
            result: Ok(Some(schedule())),
        };
        assert!(controller.handle(late(a)).is_none());
        assert!(controller.outcome().is_some_and(|o| o.schedule().is_none()));
        let landed = controller.handle(late(b));
        assert!(matches!(landed, Some(SearchUpdate::AirdatesLanded)));
        assert!(controller.outcome().is_some_and(|o| o.schedule().is_some()));
    }

    #[test]
    fn tvmaze_lookups_stop_once_no_state_would_take_their_answer() {
        let mut controller = offline(true);
        let lookups = |controller: &SearchController| -> Vec<(u64, bool)> {
            let lookups = controller.airdates.iter();
            lookups.map(|(g, stop)| (*g, stop.is_cancelled())).collect()
        };
        let shown = land(
            &mut controller,
            "Fixture Show S01E01",
            "Fixture.Show.S01E01",
        );
        let replaced = controller
            .start(SearchRequest::new("Fixture Show S01E02", false, None, None))
            .generation;
        let stopped = controller.airdates[1].1.clone();
        assert_eq!(lookups(&controller), [(shown, false), (replaced, false)]);
        let current = controller
            .start(SearchRequest::new("Fixture Show S01E03", false, None, None))
            .generation;
        assert!(stopped.is_cancelled());
        assert_eq!(lookups(&controller), [(shown, false), (current, false)]);
        controller.cancel();
        assert_eq!(lookups(&controller), [(shown, false)]);

        // A bare query looks its show up once a release shows it is a
        // series, judged on the reply before it is merged.
        let bare = controller
            .start(SearchRequest::new("Fixture Show", false, None, None))
            .generation;
        controller.handle(targets_for(bare, &[1, 2], 0));
        assert_eq!(lookups(&controller), [(shown, false)]);
        controller.handle(answered_message(
            bare,
            answer(1, &["Fixture.Show.S02E01.1080p"]),
        ));
        assert_eq!(lookups(&controller), [(shown, false), (bare, false)]);
        assert_eq!(controller.outcome().map(|o| o.len()), Some(1));

        controller.shutdown();
        assert!(controller.airdates.is_empty());
    }

    // ── loopback ─────────────────────────────────────────────────────

    struct Fake {
        url: Url,
        /// Indexer ids in the order their searches started.
        started: Arc<Mutex<Vec<u64>>>,
        started_signal: Arc<Notify>,
        gates: HashMap<u64, watch::Sender<bool>>,
        tvmaze_gate: watch::Sender<bool>,
        tvmaze_calls: Arc<AtomicUsize>,
    }

    async fn fake(
        indexers: u64,
        releases: impl Fn(u64) -> Vec<Value> + Send + Sync + 'static,
    ) -> Fake {
        let started = Arc::new(Mutex::new(Vec::new()));
        let started_signal = Arc::new(Notify::new());
        let mut gates = HashMap::new();
        let mut receivers = HashMap::new();
        for id in 1..=indexers {
            let (sender, receiver) = watch::channel(false);
            gates.insert(id, sender);
            receivers.insert(id, receiver);
        }
        let (tvmaze_gate, tvmaze_open) = watch::channel(false);
        let tvmaze_calls = Arc::new(AtomicUsize::new(0));
        let listing: Vec<Value> = (1..=indexers)
            .map(|id| json!({"id": id, "name": format!("Fixture {id}"), "enable": true}))
            .collect();
        let receivers = Arc::new(receivers);
        let releases = Arc::new(releases);
        let (log, signal) = (started.clone(), started_signal.clone());
        let search = move |RawQuery(query): RawQuery| {
            let (receivers, releases, log, signal) = (
                receivers.clone(),
                releases.clone(),
                log.clone(),
                signal.clone(),
            );
            async move {
                let query = query.unwrap_or_default();
                let id: u64 = url::form_urlencoded::parse(query.as_bytes())
                    .find(|(key, _)| key == "indexerIds")
                    .and_then(|(_, value)| value.parse().ok())
                    .unwrap_or_default();
                log.lock().unwrap_or_else(|e| e.into_inner()).push(id);
                signal.notify_waiters();
                if let Some(receiver) = receivers.get(&id) {
                    let mut receiver = receiver.clone();
                    let _ = receiver.wait_for(|open| *open).await;
                }
                axum::Json(Value::Array(releases(id)))
            }
        };
        let (calls, signal) = (tvmaze_calls.clone(), started_signal.clone());
        let tvmaze = move || {
            let (calls, signal, mut open) = (calls.clone(), signal.clone(), tvmaze_open.clone());
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                signal.notify_waiters();
                let _ = open.wait_for(|open| *open).await;
                axum::Json(json!({"name": "Fixture Show", "status": "Running",
                    "_embedded": {"episodes": [{"season": 1, "number": 2, "airdate": "2099-01-01"}]}}))
            }
        };
        let router = Router::new()
            .route(
                "/api/v1/indexer",
                get(move || std::future::ready(axum::Json(listing.clone()))),
            )
            .route("/api/v1/search", get(search))
            .route("/tvmaze/singlesearch/shows", get(tvmaze));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|_| unreachable!());
        let address = listener.local_addr().unwrap_or_else(|_| unreachable!());
        tokio::spawn(async move { axum::serve(listener, router).await });
        Fake {
            url: Url::parse(&format!("http://{address}/")).unwrap_or_else(|_| unreachable!()),
            started,
            started_signal,
            gates,
            tvmaze_gate,
            tvmaze_calls,
        }
    }

    impl Fake {
        fn open(&self, id: u64) {
            let _ = self.gates[&id].send(true);
        }

        fn started(&self) -> Vec<u64> {
            self.started
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        async fn wait_started(&self, count: usize) {
            self.wait(|fake| fake.started().len() >= count).await;
        }

        async fn wait(&self, ready: impl Fn(&Self) -> bool) {
            tokio::time::timeout(PROMPT, async {
                loop {
                    let notified = self.started_signal.notified();
                    if ready(self) {
                        return;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("the fake never saw the expected requests"));
        }
    }

    struct Live {
        controller: SearchController,
        messages: mpsc::UnboundedReceiver<SearchMessage>,
        workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    }

    /// A controller on the test's runtime; `first_only` runs only the first
    /// search's worker, isolating it from a replacement's requests.
    fn live(fake: &Fake, airdates: bool, first_only: bool) -> Live {
        let (post, messages) = mpsc::unbounded_channel();
        let workers = Arc::new(Mutex::new(Vec::new()));
        let spawned = workers.clone();
        let handle = tokio::runtime::Handle::current();
        let spawn: Spawn = Arc::new(move |work| {
            let mut spawned = spawned.lock().unwrap_or_else(|e| e.into_inner());
            if !(first_only && !spawned.is_empty()) {
                spawned.push(handle.spawn(work));
            }
        });
        let prowlarr = ProwlarrClient::new(&fake.url, KEY).unwrap_or_else(|_| unreachable!());
        let tvmaze = fake.url.join("tvmaze/").unwrap_or_else(|_| unreachable!());
        let controller = SearchController::new(
            prowlarr,
            50u64.into(),
            SearchRequest::new("", false, None, None),
            spawn,
            Arc::new(move |message| {
                let _ = post.send(message);
            }),
            airdates.then(|| tvmaze.to_string()),
        );
        Live {
            controller,
            messages,
            workers,
        }
    }

    impl Live {
        /// Deliver the next message, as the app's event loop does.
        async fn step(&mut self) -> (String, Option<SearchUpdate>) {
            let message = tokio::time::timeout(PROMPT, self.messages.recv())
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| panic!("no worker message"));
            let name = format!("{message:?}");
            (name, self.controller.handle(message))
        }

        async fn join_workers(&self) {
            let workers: Vec<_> =
                std::mem::take(&mut *self.workers.lock().unwrap_or_else(|e| e.into_inner()));
            for worker in workers {
                let joined = tokio::time::timeout(PROMPT, worker).await;
                assert!(
                    joined.is_ok_and(|joined| joined.is_ok()),
                    "worker did not finish"
                );
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn streams_each_indexer_with_a_concurrent_tvmaze_lookup() {
        let fake = fake(2, |id| {
            vec![release_payload(
                &format!("Fixture.Show.S01E02.From{id}"),
                id,
            )]
        })
        .await;
        let mut live = live(&fake, true, false);
        live.controller
            .start(SearchRequest::new("Fixture Show S01E02", false, None, None));
        let (name, update) = live.step().await;
        assert!(
            name.starts_with("TargetsKnown") && matches!(update, Some(SearchUpdate::Progressed))
        );
        // The schedule lookup runs beside the held searches, not after them.
        fake.wait(|fake| {
            fake.started().len() == 2 && fake.tvmaze_calls.load(Ordering::SeqCst) == 1
        })
        .await;
        fake.open(2);
        let (name, _) = live.step().await;
        assert!(name.starts_with("Answered"), "{name}");
        let partial = live.controller.outcome().unwrap_or_else(|| unreachable!());
        assert_eq!(titles(&partial), ["Fixture.Show.S01E02.From2"]);
        assert!(live.controller.searching().is_some());
        fake.open(1);
        let (_, update) = live.step().await;
        assert!(matches!(update, Some(SearchUpdate::Progressed)));
        let (_, update) = live.step().await;
        assert!(matches!(update, Some(SearchUpdate::Landed { .. })));
        let landed = live.controller.outcome().unwrap_or_else(|| unreachable!());
        // Target order, not arrival order.
        assert_eq!(
            titles(&landed),
            ["Fixture.Show.S01E02.From1", "Fixture.Show.S01E02.From2"]
        );
        assert!(matches!(landed.status.schedule, ScheduleStatus::Pending));
        let _ = fake.tvmaze_gate.send(true);
        let (name, update) = live.step().await;
        assert!(name.starts_with("AirdatesLanded"), "{name}");
        assert_eq!(fake.tvmaze_calls.load(Ordering::SeqCst), 1, "{name}");
        assert!(matches!(update, Some(SearchUpdate::AirdatesLanded)));
        let flagged = live.controller.outcome().unwrap_or_else(|| unreachable!());
        assert_eq!(
            flagged.schedule().map(ShowSchedule::name),
            Some("Fixture Show")
        );
        live.join_workers().await;
    }

    #[tokio::test]
    async fn undelivered_answers_bound_analysis_across_generations_but_not_control_messages() {
        let fake = fake(4, |id| vec![release_payload("Fixture", id)]).await;
        let mut live = live(&fake, false, false);
        for id in 1..=4 {
            fake.open(id);
        }
        live.controller
            .start(SearchRequest::new("first", false, None, None));
        assert!(live.step().await.0.starts_with("TargetsKnown"));
        async fn receive(messages: &mut mpsc::UnboundedReceiver<SearchMessage>) -> SearchMessage {
            tokio::time::timeout(PROMPT, messages.recv())
                .await
                .unwrap()
                .unwrap()
        }
        let first = receive(&mut live.messages).await;
        let second = receive(&mut live.messages).await;
        assert!(matches!(first, SearchMessage::Answered { .. }));
        assert!(matches!(second, SearchMessage::Answered { .. }));
        let quiet = Duration::from_millis(200);
        assert!(
            tokio::time::timeout(quiet, live.messages.recv())
                .await
                .is_err()
        );

        // A replacement may resolve immediately, but stale batches still
        // count until the foreground handles or discards them.
        live.controller
            .start(SearchRequest::new("next", false, None, None));
        assert!(live.step().await.0.starts_with("TargetsKnown"));
        fake.wait_started(8).await;
        assert!(
            tokio::time::timeout(quiet, live.messages.recv())
                .await
                .is_err()
        );
        assert!(live.controller.handle(first).is_none());
        let next = receive(&mut live.messages).await;
        assert!(matches!(next, SearchMessage::Answered { .. }));
        live.controller.cancel();
        live.join_workers().await;
        assert!(live.messages.try_recv().is_err());
        drop((second, next));
    }

    #[test]
    fn foreground_can_cancel_and_finish_while_reply_analysis_is_held() {
        // Only one runtime thread: putting CPU work on Tokio would also block
        // this foreground task. spawn_blocking would block dropping the runtime.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (release, gate) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        runtime.block_on(async {
            let fake = fake(1, |id| vec![release_payload("Held.2024", id)]).await;
            let mut live = live(&fake, false, false);
            let entered = Arc::new(Notify::new());
            let signal = entered.clone();
            let gate = Mutex::new(gate);
            let analyze = live.controller.analysis.prepare.clone();
            live.controller.analysis.prepare = Arc::new(move |answer, request, stop| {
                signal.notify_one();
                let released = gate.lock().unwrap().recv_timeout(PROMPT).is_ok();
                let result = analyze(answer, request, stop);
                let _ = done.send((released, result.is_none()));
                result
            });
            live.controller
                .start(SearchRequest::new("Held", false, None, None));
            fake.open(1);
            let (_, update) = live.step().await;
            assert!(matches!(update, Some(SearchUpdate::Progressed)));
            tokio::time::timeout(PROMPT, entered.notified())
                .await
                .unwrap();
            assert!(live.controller.outcome().is_none());
            assert!(matches!(
                live.controller.cancel(),
                Some(SessionState::Idle(_))
            ));
            live.controller.shutdown();
            live.join_workers().await;
            assert!(live.messages.try_recv().is_err());
        });
        drop(runtime);
        release.send(()).unwrap();
        assert_eq!(finished.recv_timeout(PROMPT).unwrap(), (true, true));
    }

    // Oracle: test_cancelling_a_search_never_starts_queued_indexers.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_a_search_never_starts_queued_indexers() {
        let total = client::MAX_PARALLEL_SEARCHES as u64 + 2;
        for transition in ["cancel", "replace", "shutdown"] {
            let fake = fake(total, |id| vec![release_payload(&format!("Late.{id}"), id)]).await;
            let mut live = live(&fake, false, true);
            let request = SearchRequest::new("Synthetic", false, None, None);
            live.controller.start(request.clone());
            let (name, _) = live.step().await;
            assert!(name.starts_with("TargetsKnown"));
            fake.wait_started(client::MAX_PARALLEL_SEARCHES).await;
            match transition {
                "cancel" => assert!(matches!(
                    live.controller.cancel(),
                    Some(SessionState::Idle(_))
                )),
                "replace" => {
                    let replacement = SearchRequest::new("Replacement", false, None, None);
                    live.controller.start(replacement.clone());
                    assert_eq!(live.controller.request(), &replacement);
                }
                _ => live.controller.shutdown(),
            }
            for id in 1..=total {
                fake.open(id);
            }
            live.join_workers().await;
            assert_eq!(
                fake.started().len(),
                client::MAX_PARALLEL_SEARCHES,
                "{transition}"
            );
            while let Ok(message) = live.messages.try_recv() {
                assert!(live.controller.handle(message).is_none(), "{transition}");
            }
            assert!(live.controller.outcome().is_none(), "{transition}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaving_a_search_stops_its_tvmaze_lookup() {
        for transition in ["cancel", "replace", "shutdown"] {
            let fake = fake(1, |id| vec![release_payload("Other.Film.2024", id)]).await;
            let mut live = live(&fake, true, false);
            live.controller
                .start(SearchRequest::new("Fixture Show S01E02", false, None, None));
            let (name, _) = live.step().await;
            assert!(name.starts_with("TargetsKnown"));
            fake.wait(|fake| fake.tvmaze_calls.load(Ordering::SeqCst) == 1)
                .await;
            match transition {
                "cancel" => assert!(live.controller.cancel().is_some()),
                "replace" => {
                    let replacement = SearchRequest::new("Other Film", false, None, None);
                    live.controller.start(replacement);
                }
                _ => live.controller.shutdown(),
            }
            fake.open(1);
            // TVmaze never answers: only the cancellation ends its worker.
            live.join_workers().await;
            while let Ok(message) = live.messages.try_recv() {
                assert!(!format!("{message:?}").starts_with("AirdatesLanded"));
                live.controller.handle(message);
            }
            assert_eq!(fake.tvmaze_calls.load(Ordering::SeqCst), 1, "{transition}");
            assert!(
                live.controller
                    .outcome()
                    .is_none_or(|o| o.schedule().is_none()),
                "{transition}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unknown_indexer_needle_fails_with_the_usage_message() {
        let fake = fake(1, |_| Vec::new()).await;
        let mut live = live(&fake, false, false);
        live.controller.start(SearchRequest::new(
            "film",
            false,
            Some("nowhere".into()),
            None,
        ));
        let (_, update) = live.step().await;
        assert!(matches!(update, Some(SearchUpdate::Failed { .. })));
        let failed = live.controller.failed().unwrap_or_else(|| unreachable!());
        assert!(
            failed
                .error
                .starts_with("no Prowlarr indexer name contains 'nowhere'"),
            "{}",
            failed.error
        );
        assert!(fake.started().is_empty());
        live.join_workers().await;
    }
}
