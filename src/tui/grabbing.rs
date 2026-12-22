//! Grab batches: confirmation, the worker, progress, and the quit guard.
//!
//! The batch record ([`GrabBatch`]) is the one object shared with the worker
//! task. It holds the rows exactly as confirmed and one explicit [`RowGrab`]
//! state per row; everything else — which releases were grabbed this
//! session, the modal stack, the reports — changes only on the foreground
//! thread, through `GrabController::apply`.
//!
//! A batch is *running* from its confirmation until the foreground applies
//! its [`GrabMsg::Finished`], not merely until its worker marks it done: no
//! next batch starts and a pending "wait, then quit" waits for that batch's
//! own finish, so a finish still in the mailbox can never be taken for a
//! later batch's. Quitting asks only about work still in flight: once the
//! worker has marked the running batch done its reports and exit code are
//! final, so quitting needs no guard (as the oracle's `batch.done` check).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ratatui::text::{Line, Span};
use time::Date;

use super::dialogs::{
    ConfirmGrab, Effect, GrabLog, GrabProgress, Modal, ModalStack, QuitGuard, toast,
};
use super::presentation::{ERROR, SUCCESS, WARNING};
use super::search::Spawn;
use super::state::ResultRow;
use crate::client::{GrabError, GrabOutcome, ProwlarrClient, UNKNOWN_GRAB};
use crate::formatting::{ellipsize, shared_target_note, shared_target_omissions, terminal_text};
use crate::models::{ContentKey, Magnitude, Release, plan_grabs};

/// Seconds a "cancelled" toast stays up.
const CANCELLED_TOAST_SECONDS: u64 = 2;
const NO_GRABS_TOAST_SECONDS: u64 = 3;
/// Fallback failure text when a `GrabError` carries an empty message.
const UNNAMED_FAILURE: &str = "grab failed";

pub(super) fn failure_reason(error: &GrabError) -> &str {
    if error.message.is_empty() {
        UNNAMED_FAILURE
    } else {
        &error.message
    }
}

/// A worker → foreground message. No `Debug`: the content key is redacted from logs.
#[derive(Clone)]
pub enum GrabMsg {
    /// Wake the display. Progress is read directly from the active batch.
    Progressed,
    /// A row's content was grabbed: it gets the session `✓`.
    RowGrabbed(ContentKey),
    /// The worker ended (normally, aborted, or by panic).
    Finished(Arc<GrabBatch>),
}

impl GrabMsg {
    /// The variant name, for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Progressed => "Progressed",
            Self::RowGrabbed(..) => "RowGrabbed",
            Self::Finished(_) => "Finished",
        }
    }
}

/// A label for a confirmed row: a folded alternate is `head.alternate`.
pub fn grab_row_label(row: &ResultRow) -> String {
    if row.alternate_number != 0 && !row.expanded {
        format!("{}.{}", row.position, row.alternate_number)
    } else {
        row.position.to_string()
    }
}

/// One confirmed row's place in its batch. States only move forward:
/// `Queued → Sending → Grabbed | Failed`, and a row never claimed ends
/// `NotSent`. Only a `Queued` row can be claimed, so each confirmed target
/// is submitted at most once; a terminal state is never overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowGrab {
    /// Confirmed, waiting for its turn.
    Queued,
    /// Claimed: its POST is in flight.
    Sending,
    /// Prowlarr acknowledged the grab.
    Grabbed,
    /// The POST failed; `outcome` says whether Prowlarr may have it anyway.
    Failed(GrabError),
    /// The batch ended (quit now) before this row's turn: never submitted.
    NotSent,
}

impl RowGrab {
    /// The legacy outcome view: `None` until a submission ends.
    pub fn outcome(&self) -> Option<Result<(), GrabError>> {
        match self {
            Self::Grabbed => Some(Ok(())),
            Self::Failed(error) => Some(Err(error.clone())),
            Self::Queued | Self::Sending | Self::NotSent => None,
        }
    }

    /// Submitted and answered (or definitely failed).
    pub fn sent(&self) -> bool {
        matches!(self, Self::Grabbed | Self::Failed(_))
    }
}

#[derive(Debug, Clone, Default)]
struct BatchState {
    rows: Vec<RowGrab>,
    // A batch may cross midnight. Date each POST at claim, not batch completion.
    claims: Vec<(usize, Date)>,
    abort: bool,
    done: bool,
}

impl BatchState {
    fn in_flight(&self) -> Option<usize> {
        self.rows.iter().position(|row| *row == RowGrab::Sending)
    }
}

/// A POST interrupted before its answer (worker unwound or was cancelled)
/// may still have reached Prowlarr.
fn interrupted() -> GrabError {
    GrabError {
        outcome: GrabOutcome::Unknown,
        message: format!("grab interrupted before Prowlarr answered; {UNKNOWN_GRAB}"),
    }
}

/// One confirmed grab run, shared between the worker task and the UI.
///
/// Claiming the next row, recording outcomes, finishing, requesting an
/// abort and reading a consistent view share one lock.
pub struct GrabBatch {
    rows: Vec<ResultRow>,
    /// Confirmed omissions (omitted pick, the pick that carries its target),
    /// not pending requests or failures.
    shared: Vec<(ResultRow, ResultRow)>,
    state: Mutex<BatchState>,
}

impl std::fmt::Debug for GrabBatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Rows carry release links; show the state only.
        f.debug_struct("GrabBatch")
            .field("rows", &self.rows.len())
            .field("shared", &self.shared.len())
            .field("state", &self.snapshot())
            .finish()
    }
}

/// A point-in-time consistent view of a [`GrabBatch`] for rendering.
/// `outcomes` and `in_flight` are derived from `states`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabSnapshot {
    pub outcomes: Vec<Option<Result<(), GrabError>>>,
    pub in_flight: Option<usize>,
    pub abort: bool,
    pub done: bool,
    /// Each confirmed row's state, in batch order.
    pub states: Vec<RowGrab>,
}

impl GrabSnapshot {
    fn count(&self, keep: impl Fn(&RowGrab) -> bool) -> usize {
        self.states.iter().filter(|state| keep(state)).count()
    }
    pub fn grabbed(&self) -> usize {
        self.count(|s| *s == RowGrab::Grabbed)
    }
    pub fn failed_count(&self) -> usize {
        self.count(|s| matches!(s, RowGrab::Failed(_)))
    }
    pub fn sent(&self) -> usize {
        self.count(RowGrab::sent)
    }
    /// Rows neither answered nor in flight (once done, the unsent ones).
    pub fn queued(&self) -> usize {
        self.count(|s| matches!(s, RowGrab::Queued | RowGrab::NotSent))
    }
    /// Confirmed rows a quit-now left unsent; nonzero only once done.
    pub fn dropped(&self) -> usize {
        self.count(|s| *s == RowGrab::NotSent)
    }
    pub fn title(&self) -> &'static str {
        if !self.done {
            "Grabbing…"
        } else if self.dropped() > 0 {
            "Grab cancelled"
        } else if self.failed_count() > 0 {
            "Grab complete with failures"
        } else {
            "Grab complete"
        }
    }
}

impl GrabBatch {
    pub fn for_rows(rows: Vec<ResultRow>, shared: Vec<(ResultRow, ResultRow)>) -> Self {
        let states = vec![RowGrab::Queued; rows.len()];
        Self {
            rows,
            shared,
            state: Mutex::new(BatchState {
                rows: states,
                ..BatchState::default()
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, BatchState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn rows(&self) -> &[ResultRow] {
        &self.rows
    }

    pub fn shared(&self) -> &[(ResultRow, ResultRow)] {
        &self.shared
    }

    /// Every confirmed pick: the rows sent plus the shared-target omissions.
    /// The app clears exactly these marks when the batch finishes.
    pub fn picks(&self) -> Vec<ResultRow> {
        self.rows
            .iter()
            .chain(self.shared.iter().map(|(omitted, _)| omitted))
            .cloned()
            .collect()
    }

    /// Move `index` from `Queued` to `Sending`. Refused after an abort or
    /// finish, while another row is in flight, and for a row already
    /// claimed: the caller may submit only when this returns `true`.
    pub fn claim(&self, index: usize) -> bool {
        self.claim_on(index, crate::airdates::local_today())
    }

    fn claim_on(&self, index: usize, day: Date) -> bool {
        let mut state = self.lock();
        if state.abort || state.done || state.in_flight().is_some() {
            return false;
        }
        match state.rows.get_mut(index) {
            Some(row @ RowGrab::Queued) => {
                *row = RowGrab::Sending;
                state.claims.push((index, day));
                true
            }
            _ => false,
        }
    }

    /// Record the answer for the claimed row `index`. Only a `Sending` row
    /// takes an outcome, once; any other answer is ignored.
    pub fn complete(&self, index: usize, outcome: Result<(), GrabError>) {
        self.try_complete(index, outcome);
    }

    /// [`Self::complete`], reporting whether the outcome was recorded.
    fn try_complete(&self, index: usize, outcome: Result<(), GrabError>) -> bool {
        let mut state = self.lock();
        match state.rows.get_mut(index) {
            Some(row @ RowGrab::Sending) => {
                *row = match outcome {
                    Ok(()) => RowGrab::Grabbed,
                    Err(error) => RowGrab::Failed(error),
                };
                true
            }
            _ => false,
        }
    }

    /// End the batch: unclaimed rows become `NotSent`, and a row still
    /// `Sending` (its worker unwound or was dropped mid-POST) fails with
    /// an unknown outcome. Idempotent.
    pub fn finish(&self) {
        let mut state = self.lock();
        for row in &mut state.rows {
            match row {
                RowGrab::Queued => *row = RowGrab::NotSent,
                RowGrab::Sending => *row = RowGrab::Failed(interrupted()),
                RowGrab::Grabbed | RowGrab::Failed(_) | RowGrab::NotSent => {}
            }
        }
        state.done = true;
    }

    pub fn request_abort(&self) {
        self.lock().abort = true;
    }

    pub fn snapshot(&self) -> GrabSnapshot {
        let state = self.lock();
        GrabSnapshot {
            outcomes: state.rows.iter().map(RowGrab::outcome).collect(),
            in_flight: state.in_flight(),
            abort: state.abort,
            done: state.done,
            states: state.rows.clone(),
        }
    }

    pub fn abort(&self) -> bool {
        self.lock().abort
    }

    pub fn done(&self) -> bool {
        self.lock().done
    }

    /// Acknowledged releases and their local submission dates, in POST order.
    pub(super) fn successful_submissions(&self) -> Vec<(&ResultRow, Date)> {
        let state = self.lock();
        state
            .claims
            .iter()
            .filter(|(index, _)| state.rows[*index] == RowGrab::Grabbed)
            .map(|&(index, day)| (&self.rows[index], day))
            .collect()
    }

    #[cfg(test)]
    pub fn outcomes(&self) -> Vec<Option<Result<(), GrabError>>> {
        self.lock().rows.iter().map(RowGrab::outcome).collect()
    }

    /// Each confirmed row's state, in batch order.
    #[cfg(test)]
    pub fn states(&self) -> Vec<RowGrab> {
        self.lock().rows.clone()
    }

    #[cfg(test)]
    pub fn grabbed(&self) -> usize {
        self.snapshot().grabbed()
    }

    /// Failed rows with their errors, in batch order.
    pub fn failed(&self) -> Vec<(ResultRow, GrabError)> {
        let state = self.lock();
        self.rows
            .iter()
            .zip(&state.rows)
            .filter_map(|(row, state)| match state {
                RowGrab::Failed(error) => Some((row.clone(), error.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn sent(&self) -> usize {
        self.snapshot().sent()
    }

    pub fn dropped(&self) -> usize {
        self.snapshot().dropped()
    }

    pub fn title(&self) -> &'static str {
        self.snapshot().title()
    }

    /// Done with every row grabbed: its progress dialog closes itself.
    pub(super) fn all_succeeded(&self) -> bool {
        let snap = self.snapshot();
        snap.done && snap.failed_count() == 0 && snap.dropped() == 0
    }
}

/// The plain-text batch outcome printed to stdout after the app exits.
pub fn grab_report_lines(batch: &GrabBatch) -> Vec<String> {
    let snap = batch.snapshot();
    let failed = batch.failed();
    let mut summary = format!("{} grabbed, {} failed", snap.grabbed(), failed.len());
    if snap.dropped() > 0 {
        summary += &format!(", {} not sent", snap.dropped());
    }
    if !batch.shared.is_empty() {
        summary += &format!(", {}", shared_target_omissions(batch.shared.len()));
    }
    let mut lines = vec![summary];
    for (row, state) in batch.rows.iter().zip(&snap.states) {
        if *state == RowGrab::Grabbed {
            lines.push(format!(
                "  ✓ {}. {}",
                grab_row_label(row),
                terminal_text(&row.release.title)
            ));
        }
    }
    for (row, error) in &failed {
        lines.push(format!(
            "  {}. {}: {}",
            grab_row_label(row),
            terminal_text(&row.release.title),
            terminal_text(failure_reason(error))
        ));
    }
    let dropped: Vec<String> = batch
        .rows
        .iter()
        .zip(&snap.states)
        .filter(|(_, state)| **state == RowGrab::NotSent)
        .map(|(row, _)| grab_row_label(row))
        .collect();
    if !dropped.is_empty() {
        lines.push(format!(
            "  not sent (quit before their turn): {}",
            dropped.join(", ")
        ));
    }
    for (omitted, kept) in &batch.shared {
        lines.push(format!(
            "  {}",
            shared_target_note(grab_row_label(omitted), grab_row_label(kept))
        ));
    }
    lines
}

/// The compact one-row outcome for the status region: the first failed
/// title by name and the rest by count. Full reasons live in the log.
pub fn grab_result_line(batch: &GrabBatch) -> Line<'static> {
    let snap = batch.snapshot();
    let mut text = Line::from(vec![
        Span::styled("✓ ", SUCCESS),
        Span::raw(format!("{} grabbed", snap.grabbed())),
    ]);
    if !batch.shared.is_empty() {
        text.push_span(Span::styled(
            format!(" · {}", shared_target_omissions(batch.shared.len())),
            WARNING,
        ));
    }
    let failed = batch.failed();
    if let Some((row, _)) = failed.first() {
        let more = match failed.len() - 1 {
            0 => String::new(),
            more => format!(", +{more} more"),
        };
        text.push_span(" · ");
        text.push_span(Span::styled("✗ ", ERROR));
        text.push_span(Span::styled(
            format!(
                "{} failed ({}{more})",
                failed.len(),
                ellipsize(&terminal_text(&row.release.title), 24)
            ),
            ERROR,
        ));
    }
    if snap.dropped() > 0 {
        text.push_span(Span::styled(
            format!(" · {} not sent", snap.dropped()),
            WARNING,
        ));
    }
    text
}

/// What the quit guard answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitChoice {
    /// Enter: wait for the batch, then quit.
    Wait,
    /// `q`: let the in-flight request finish, drop the queue, then quit.
    Now,
    /// Esc: keep working (undoes an earlier wait).
    Stay,
}

pub type GrabPost = Arc<dyn Fn(GrabMsg) + Send + Sync>;

/// Current row labels whose POST target or content was submitted before.
#[derive(Default)]
pub(super) struct RepeatGrabs {
    pub grabbed: Vec<String>,
    pub unknown: Vec<String>,
}

/// Owns the session's batches and the `✓` set; foreground only.
pub struct GrabController {
    client: ProwlarrClient,
    spawn: Spawn,
    post: GrabPost,
    /// The newest confirmed batch, running or not.
    batch: Option<Arc<GrabBatch>>,
    /// The batch whose `Finished` the foreground has not applied yet.
    active: Option<Arc<GrabBatch>>,
    reports: Vec<Arc<GrabBatch>>,
    grabbed_keys: HashSet<ContentKey>,
    quit_after: bool,
}

impl GrabController {
    /// `client` should be dedicated to grabs, so abandoned searches cannot
    /// starve them.
    pub fn new(client: ProwlarrClient, spawn: Spawn, post: GrabPost) -> Self {
        Self {
            client,
            spawn,
            post,
            batch: None,
            active: None,
            reports: Vec::new(),
            grabbed_keys: HashSet::new(),
            quit_after: false,
        }
    }

    /// The newest confirmed batch.
    pub fn batch(&self) -> Option<&Arc<GrabBatch>> {
        self.batch.as_ref()
    }

    /// Every confirmed batch this session, oldest first.
    pub fn reports(&self) -> &[Arc<GrabBatch>] {
        &self.reports
    }

    /// Content grabbed this session (the `✓` mark).
    pub fn grabbed_keys(&self) -> &HashSet<ContentKey> {
        &self.grabbed_keys
    }

    #[cfg(test)]
    pub fn quit_after(&self) -> bool {
        self.quit_after
    }

    /// A batch is confirmed and the foreground has not applied its finish.
    pub fn running(&self) -> bool {
        self.active.is_some()
    }

    /// 1 when a confirmed row failed or was never sent.
    pub fn exit_code(&self) -> u8 {
        u8::from(
            self.reports
                .iter()
                .any(|b| !b.failed().is_empty() || b.dropped() > 0),
        )
    }

    /// A renamed listing can have the same POST target; a mirror can have
    /// the same content but a different target. Neither needs a second log.
    fn repeat_grabs(&self, picks: &[ResultRow]) -> RepeatGrabs {
        #[derive(Default)]
        struct Prior<'a> {
            targets: HashSet<(&'a Magnitude, &'a str)>,
            hashes: HashSet<String>,
        }
        let mut repeats = RepeatGrabs::default();
        if self.reports.is_empty() {
            return repeats;
        }
        let mut grabbed = Prior::default();
        let mut unknown = Prior::default();
        for batch in &self.reports {
            for (row, state) in batch.rows().iter().zip(&batch.lock().rows) {
                let prior = match state {
                    RowGrab::Grabbed => &mut grabbed,
                    RowGrab::Failed(error) if error.outcome == GrabOutcome::Unknown => &mut unknown,
                    _ => continue,
                };
                if let Some(target) = row.release.grab_target() {
                    prior.targets.insert(target);
                }
                // A fallback Listing key already includes the POST target.
                if let Some(ContentKey::Hash(hash)) = row.release.content_key() {
                    prior.hashes.insert(hash);
                }
            }
        }
        for row in picks {
            let target = row.release.grab_target();
            let content = row.release.content_key();
            let matches = |prior: &Prior| {
                target.is_some_and(|t| prior.targets.contains(&t))
                    || matches!(&content, Some(ContentKey::Hash(hash)) if prior.hashes.contains(hash))
            };
            if matches(&grabbed) {
                repeats.grabbed.push(grab_row_label(row));
            }
            if matches(&unknown) {
                repeats.unknown.push(grab_row_label(row));
            }
        }
        repeats
    }

    /// Open the confirmation dialog. Nothing is sent unless it answers yes.
    /// `picks` are copied: a group can be reopened or renumbered while a
    /// confirmed batch runs, and labels stay as confirmed.
    pub(super) fn confirm(
        &self,
        modals: &mut ModalStack,
        picks: &[ResultRow],
        library_match: &dyn Fn(&Release) -> Option<String>,
    ) {
        let plan = plan_grabs(picks.iter().enumerate().map(|(i, row)| (i, &*row.release)));
        let send: Vec<ResultRow> = plan.send.iter().map(|&i| picks[i].clone()).collect();
        let shared = plan
            .shared
            .iter()
            .map(|&(omitted, kept)| (picks[omitted].clone(), picks[kept].clone()))
            .collect();
        let matches = send.iter().map(|row| library_match(&row.release)).collect();
        let repeats = self.repeat_grabs(picks);
        modals.push(Modal::ConfirmGrab(ConfirmGrab::new(
            send, shared, matches, repeats,
        )));
    }

    /// The confirmation's answer.
    pub(super) fn confirmed(
        &mut self,
        modals: &mut ModalStack,
        send: Vec<ResultRow>,
        shared: Vec<(ResultRow, ResultRow)>,
        yes: bool,
    ) -> Vec<Effect> {
        if !yes {
            return vec![toast(
                "cancelled — nothing grabbed",
                CANCELLED_TOAST_SECONDS,
            )];
        }
        if self.active.is_some() {
            // One batch at a time: the app reopens progress instead of
            // confirming while one runs, so this is a misrouted answer.
            self.show_progress(modals);
            return Vec::new();
        }
        let batch = Arc::new(GrabBatch::for_rows(send, shared));
        self.batch = Some(batch.clone());
        self.active = Some(batch.clone());
        self.quit_after = false;
        self.reports.push(batch.clone());
        self.show_progress(modals);
        (self.spawn)(Box::pin(grab_worker(
            self.client.clone(),
            batch,
            self.post.clone(),
        )));
        vec![Effect::GrabStarted]
    }

    /// Show the running (or last) batch's progress, unless it already shows.
    pub(super) fn show_progress(&self, modals: &mut ModalStack) {
        let Some(batch) = &self.batch else { return };
        if modals
            .iter()
            .any(|modal| matches!(modal, Modal::GrabProgress(_)))
        {
            return;
        }
        modals.push(Modal::GrabProgress(GrabProgress::new(batch.clone())));
    }

    pub(super) fn show_log(&self, modals: &mut ModalStack) -> Vec<Effect> {
        if self.reports.is_empty() {
            return vec![toast("no grabs yet this session", NO_GRABS_TOAST_SECONDS)];
        }
        modals.push(Modal::GrabLog(GrabLog::new(self.reports.clone())));
        Vec::new()
    }

    /// `batch` runs until the foreground applies its finish.
    pub(super) fn is_active(&self, batch: &Arc<GrabBatch>) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, batch))
    }

    /// Only the active batch can finish. A `✓` is a fact about the content,
    /// whichever batch reports it. Progress alone never changes the table.
    pub(super) fn apply(&mut self, modals: &mut ModalStack, msg: GrabMsg) -> Vec<Effect> {
        match msg {
            GrabMsg::RowGrabbed(key) => {
                if self.grabbed_keys.insert(key) {
                    vec![Effect::GrabMarked]
                } else {
                    Vec::new()
                }
            }
            GrabMsg::Finished(batch) if self.is_active(&batch) => {
                self.active = None;
                let mut effects = vec![Effect::GrabFinished(batch.clone())];
                // All-success needs no reading: the status line already says
                // "✓ N grabbed". Failures keep the dialog up with their reasons.
                if batch.all_succeeded()
                    && matches!(modals.top(), Some(Modal::GrabProgress(p)) if Arc::ptr_eq(p.batch(), &batch))
                {
                    modals.pop();
                }
                if self.quit_after {
                    effects.push(Effect::Exit);
                }
                effects
            }
            GrabMsg::Progressed | GrabMsg::Finished(_) => Vec::new(),
        }
    }

    /// `q` in progress, Ctrl+Q, Ctrl+C, and main-screen `q`.
    pub(super) fn quit_guarded(&self, modals: &mut ModalStack) -> Vec<Effect> {
        if matches!(modals.top(), Some(Modal::QuitGuard(_))) {
            // A second guard would need two Escs to get back to the batch.
            return Vec::new();
        }
        match &self.active {
            Some(batch) if !batch.done() => {
                modals.push(Modal::QuitGuard(QuitGuard::new(batch.clone())));
                Vec::new()
            }
            _ => vec![Effect::Exit],
        }
    }

    /// The quit guard's answer. Quitting waits for the running batch's
    /// finish; once its worker is done (under the guard) it is now.
    pub(super) fn decided(&mut self, choice: QuitChoice) -> Vec<Effect> {
        let active = self.active.clone();
        match choice {
            QuitChoice::Now => {
                if let Some(batch) = &active {
                    batch.request_abort();
                }
                self.quit_after = true;
            }
            QuitChoice::Wait => self.quit_after = true,
            // "Keep working" undoes an earlier "wait, then quit"; an abort
            // already sent cannot be undone, and the guard says so.
            QuitChoice::Stay => self.quit_after = active.as_ref().is_some_and(|b| b.abort()),
        }
        if self.quit_after && active.as_ref().is_none_or(|batch| batch.done()) {
            return vec![Effect::Exit];
        }
        Vec::new()
    }
}

/// Finishes the batch and reports it even if the worker unwinds.
struct FinishGuard {
    batch: Arc<GrabBatch>,
    post: GrabPost,
}

impl Drop for FinishGuard {
    fn drop(&mut self) {
        self.batch.finish();
        (self.post)(GrabMsg::Finished(self.batch.clone()));
    }
}

/// Send each row once, in order, until the batch ends or an abort.
/// An in-flight request always completes; uncertain POSTs are never replayed.
async fn grab_worker(client: ProwlarrClient, batch: Arc<GrabBatch>, post: GrabPost) {
    let _finish = FinishGuard {
        batch: batch.clone(),
        post: post.clone(),
    };
    for index in 0..batch.rows.len() {
        if !batch.claim(index) {
            break;
        }
        post(GrabMsg::Progressed);
        let release = &batch.rows[index].release;
        match client.grab(release).await {
            Ok(()) => {
                if batch.try_complete(index, Ok(()))
                    && let Some(key) = release.content_key()
                {
                    post(GrabMsg::RowGrabbed(key));
                }
            }
            Err(error) => {
                batch.complete(index, Err(error));
            }
        }
        // The next claim or the finish guard always wakes the display.
    }
}

#[cfg(test)]
#[path = "grabbing/tests.rs"]
mod tests;
