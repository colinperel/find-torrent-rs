use super::*;
use crate::client::GrabOutcome;
use crate::tui::dialogs::fake::{Fake, Harness, ch, key, release, rows};
use crate::tui::dialogs::{Effect, Modal, WorkflowMsg};
use crossterm::event::KeyCode;
use serde_json::json;

fn folded(position: usize, alternate: usize, title: &str, guid: &str) -> ResultRow {
    let mut row = ResultRow::new(position, release(title, guid, 1));
    row.alternate_number = alternate;
    row
}

fn top(h: &Harness) -> &'static str {
    match h.workflows.modals().top() {
        None => "main",
        Some(Modal::ConfirmGrab(_)) => "confirm",
        Some(Modal::GrabProgress(_)) => "progress",
        Some(Modal::GrabLog(_)) => "log",
        Some(Modal::QuitGuard(_)) => "guard",
        Some(Modal::Help(_)) => "help",
        Some(Modal::HistorySearch(_)) => "history",
        Some(Modal::UpNext(_)) => "up-next",
        Some(Modal::ScheduleDetails(_)) => "schedule",
    }
}

fn finished(h: &Harness) -> bool {
    h.workflows.grabs().batch().is_some_and(|b| b.done())
        && h.effects
            .iter()
            .any(|e| matches!(e, Effect::GrabFinished(_)))
}

fn exits(h: &Harness) -> usize {
    h.effects
        .iter()
        .filter(|e| matches!(e, Effect::Exit))
        .count()
}

fn no_match(_: &crate::models::Release) -> Option<String> {
    None
}

// Oracle: test_folded_labels_in_grab_log_and_exit_report.
#[test]
fn reports_keep_folded_labels_reasons_and_omissions() {
    let head = folded(1, 0, "Fixture Film 2024 1080p", "a");
    let failed = folded(1, 1, "Fixture Film 2024 720p", "b");
    let dropped = folded(1, 2, "Fixture Film 2024 480p", "c");
    let omitted = folded(2, 1, "Fixture Film 2024 720p mirror", "d");
    let batch = GrabBatch::for_rows(vec![head, failed.clone(), dropped], vec![(omitted, failed)]);
    assert!(batch.claim(0));
    batch.complete(0, Ok(()));
    assert!(batch.claim(1));
    batch.complete(
        1,
        Err(GrabError {
            outcome: GrabOutcome::Unknown,
            message: "timed out".into(),
        }),
    );
    batch.request_abort();
    assert!(!batch.claim(2), "an abort stops the next claim");
    assert_eq!(batch.dropped(), 0, "dropped is meaningful only once done");
    batch.finish();
    assert_eq!(
        grab_report_lines(&batch),
        [
            "1 grabbed, 1 failed, 1 not sent, 1 shared-target pick omitted",
            "  ✓ 1. Fixture Film 2024 1080p",
            "  1.1. Fixture Film 2024 720p: timed out",
            "  not sent (quit before their turn): 1.2",
            "  Result 2.1 shares a Prowlarr target with result 1.1; omitted from this batch.",
        ]
    );
    assert_eq!(batch.title(), "Grab cancelled");
    assert_eq!(batch.picks().len(), 4, "omitted picks are cleared too");
}

// Oracle: test_a_failed_grab_does_not_abort_the_batch (status line).
#[test]
fn result_line_names_the_first_failure_and_counts_the_rest() {
    let rows = rows(vec![
        release("Good.Film", "a", 1),
        release("Flagged.Film.2012.1080p.BluRay", "b", 1),
        release("Other.Film", "c", 1),
    ]);
    let batch = GrabBatch::for_rows(rows, Vec::new());
    assert!(batch.claim(0));
    batch.complete(0, Ok(()));
    assert!(batch.claim(1));
    batch.complete(
        1,
        Err(GrabError {
            outcome: GrabOutcome::Rejected,
            message: "refused".into(),
        }),
    );
    let line = grab_result_line(&batch);
    assert_eq!(
        crate::tui::presentation::plain(&line),
        "✓ 1 grabbed · ✗ 1 failed (Flagged.Film.2012.1080p…)"
    );
    assert!(batch.claim(2));
    batch.complete(
        2,
        Err(GrabError {
            outcome: GrabOutcome::Rejected,
            message: "refused".into(),
        }),
    );
    batch.finish();
    let line = crate::tui::presentation::plain(&grab_result_line(&batch));
    assert!(
        line.ends_with("2 failed (Flagged.Film.2012.1080p…, +1 more)"),
        "{line}"
    );
    assert_eq!(batch.title(), "Grab complete with failures");
}

fn grab_error(outcome: GrabOutcome, message: &str) -> GrabError {
    GrabError {
        outcome,
        message: message.into(),
    }
}

#[test]
fn successful_submissions_use_each_claim_day_even_if_a_batch_spans_midnight() {
    let batch = GrabBatch::for_rows(
        rows(vec![
            release("Alpha S01", "a", 1),
            release("Bravo S01", "b", 1),
        ]),
        Vec::new(),
    );
    let days = [
        time::macros::date!(2026 - 10 - 31),
        time::macros::date!(2026 - 11 - 01),
    ];
    for (index, day) in days.into_iter().enumerate() {
        assert!(batch.claim_on(index, day));
        batch.complete(index, Ok(()));
    }
    batch.finish();
    assert_eq!(
        batch
            .successful_submissions()
            .into_iter()
            .map(|(_, date)| date)
            .collect::<Vec<_>>(),
        days
    );
}

#[test]
fn row_states_only_move_forward_and_each_row_is_claimed_once() {
    use RowGrab::{Failed, Grabbed, NotSent, Queued, Sending};
    let batch = GrabBatch::for_rows(
        rows(vec![
            release("Film A", "a", 1),
            release("Film B", "b", 1),
            release("Film C", "c", 1),
        ]),
        Vec::new(),
    );
    let unknown = grab_error(GrabOutcome::Unknown, "no answer");
    assert_eq!(batch.states(), [Queued, Queued, Queued]);
    assert!(
        !batch.try_complete(0, Ok(())),
        "an unclaimed row takes no outcome"
    );
    assert!(batch.claim(0));
    assert_eq!(batch.states(), [Sending, Queued, Queued]);
    assert!(!batch.claim(0), "a row is claimed once");
    assert!(!batch.claim(1), "one request in flight at a time");
    assert!(!batch.claim(3), "no such row");
    assert!(batch.try_complete(0, Ok(())));
    assert!(
        !batch.try_complete(0, Err(grab_error(GrabOutcome::Rejected, "late"))),
        "an outcome is never overwritten"
    );
    batch.complete(0, Err(grab_error(GrabOutcome::Rejected, "late")));
    assert_eq!(batch.states()[0], Grabbed, "nor through the public method");
    assert!(!batch.claim(0), "a grabbed row is never resent");
    assert!(batch.claim(1));
    assert!(batch.try_complete(1, Err(unknown.clone())));
    assert!(!batch.claim(1), "an unknown outcome is never replayed");
    assert_eq!(batch.states(), [Grabbed, Failed(unknown.clone()), Queued]);
    batch.finish();
    let ended = batch.states();
    assert_eq!(ended, [Grabbed, Failed(unknown.clone()), NotSent]);
    batch.finish();
    assert_eq!(batch.states(), ended, "finishing twice changes nothing");
    assert!(!batch.claim(2), "nothing is claimed after the batch ends");
    assert!(!batch.try_complete(2, Ok(())));
    batch.complete(2, Ok(()));
    let snap = batch.snapshot();
    assert_eq!(snap.states, ended);
    assert_eq!(snap.outcomes, [Some(Ok(())), Some(Err(unknown)), None]);
    assert_eq!(batch.successful_submissions().len(), 1);
    assert_eq!(
        (snap.in_flight, snap.sent(), snap.queued(), snap.dropped()),
        (None, 2, 1, 1)
    );
    assert_eq!(snap.title(), "Grab cancelled");
}

// A POST cut off before its answer (the worker cancelled or unwound) may
// have reached Prowlarr: it is an unknown outcome, never "not sent".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interrupted_post_is_an_unknown_outcome_and_never_resent() {
    use crate::tui::dialogs::fake::KEY;
    let fake = Fake::start().await;
    fake.hold_grabs();
    let client = ProwlarrClient::new(&fake.url, KEY).expect("client");
    let picks = rows(vec![release("Film A", "a", 1), release("Film B", "b", 2)]);
    let batch = Arc::new(GrabBatch::for_rows(picks.clone(), Vec::new()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let post: GrabPost = Arc::new(move |msg| {
        let _ = tx.send(msg);
    });
    let worker = tokio::spawn(grab_worker(client.clone(), batch.clone(), post.clone()));
    fake.wait_grabs(1).await;
    assert_eq!(batch.snapshot().in_flight, Some(0));
    worker.abort();
    assert!(worker.await.is_err_and(|e| e.is_cancelled()));

    assert!(batch.done());
    let [RowGrab::Failed(error), RowGrab::NotSent] = &batch.states()[..] else {
        panic!("{:?}", batch.states())
    };
    assert_eq!(error.outcome, GrabOutcome::Unknown);
    assert!(error.message.contains("check Prowlarr history"), "{error}");
    let mut finished = 0;
    while let Ok(msg) = rx.try_recv() {
        if matches!(&msg, GrabMsg::Finished(b) if Arc::ptr_eq(b, &batch)) {
            finished += 1;
        }
    }
    assert_eq!(finished, 1, "teardown still reports the batch once");
    assert_eq!(
        grab_report_lines(&batch),
        [
            "0 grabbed, 1 failed, 1 not sent",
            "  1. Film A: grab interrupted before Prowlarr answered; grab outcome is unknown; check Prowlarr history before retrying",
            "  not sent (quit before their turn): 2",
        ]
    );
    assert_eq!(batch.title(), "Grab cancelled");
    assert!(!batch.claim(0) && !batch.claim(1));
    fake.grab_permits.add_permits(1);
    assert_eq!(fake.posts(), [json!({"guid": "a", "indexerId": 1})]);

    // A later confirmation of the same target warns instead of trusting it.
    let spawn: Spawn = Arc::new(|_| panic!("nothing is confirmed"));
    let mut grabs = GrabController::new(client, spawn, post);
    grabs.reports.push(batch);
    let repeats = grabs.repeat_grabs(&picks);
    assert_eq!(repeats.unknown, ["1"]);
    assert!(repeats.grabbed.is_empty());
    assert_eq!(grabs.exit_code(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn confirmation_keys_live_on_the_buttons_and_enter_cancels() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![release("Film A", "a", 1), release("Film B", "b", 2)]);
    h.workflows.confirm_grab(&picks, &no_match);
    let shown = h.text();
    assert_eq!(top(&h), "confirm");
    assert!(shown.contains("Grab 2 releases?"));
    assert_eq!(shown.matches("y grab 2").count(), 1);
    assert_eq!(shown.matches("n cancel").count(), 1);
    assert!(!shown.contains("y confirm") && !shown.contains("n / Esc cancel"));
    // A mashed Enter lands on Cancel.
    h.press(&[key(KeyCode::Enter)]);
    assert_eq!(top(&h), "main");
    assert!(
        h.toasts()
            .iter()
            .any(|t| t == "cancelled — nothing grabbed")
    );
    assert!(h.workflows.grabs().reports().is_empty());
    // Tab to the grab button, then Enter confirms.
    h.workflows.confirm_grab(&picks, &no_match);
    assert!(h.text().contains("y grab 2"));
    h.press(&[key(KeyCode::Tab), key(KeyCode::Enter)]);
    h.until(finished).await;
    assert_eq!(fake.posts().len(), 2);
}

/// Press the keys a terminal's bytes decode to, as the fullscreen loop does.
#[cfg(unix)]
fn type_bytes(h: &mut Harness, bytes: &[u8]) {
    let mut decoder = crate::tui::decode::Decoder::default();
    let mut events = Vec::new();
    decoder.push(bytes, &mut events);
    let keys: Vec<_> = events
        .into_iter()
        .filter_map(|e| match e {
            crossterm::event::Event::Key(k) => Some(k),
            _ => None,
        })
        .collect();
    h.press(&keys);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decoded_confirmation_keys_cancel_or_grab_exactly_once() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![release("Film A", "a", 1), release("Film B", "b", 2)]);
    h.workflows.confirm_grab(&picks, &no_match);
    assert!(h.text().contains("y grab 2"));
    // Shift+y, in every encoding, is not y.
    for shifted in [&b"Y"[..], b"\x1b[121;2u", b"\x1b[89;2u", b"\x1b[121:89;2u"] {
        type_bytes(&mut h, shifted);
        assert_eq!(top(&h), "confirm", "{shifted:?}");
    }
    // Tab to Grab, Shift+Tab back to Cancel, a physical Enter cancels.
    type_bytes(&mut h, b"\t\x1b[Z\r");
    assert_eq!(top(&h), "main");
    assert!(h.workflows.grabs().reports().is_empty() && fake.posts().is_empty());
    // A plain y grabs, once.
    h.workflows.confirm_grab(&picks, &no_match);
    assert!(h.text().contains("y grab 2"));
    type_bytes(&mut h, b"y");
    h.until(finished).await;
    h.settle().await;
    assert_eq!(fake.posts().len(), 2);
    assert_eq!(h.workflows.grabs().reports().len(), 1);
}

// Oracle: test_progress_closes_itself_only_when_every_grab_succeeds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progress_closes_itself_only_when_every_grab_succeeds() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![release("Film A", "a", 1), release("Film B", "b", 2)]);
    h.workflows.confirm_grab(&picks, &no_match);
    h.confirm();
    assert!(matches!(h.effects.last(), Some(Effect::GrabStarted)));
    h.until(finished).await;
    assert_eq!(top(&h), "main");
    assert_eq!(
        fake.posts(),
        [
            json!({"guid": "a", "indexerId": 1}),
            json!({"guid": "b", "indexerId": 2})
        ]
    );
    assert_eq!(h.workflows.exit_code(), 0);
    assert_eq!(
        h.workflows.grabs().grabbed_keys().len(),
        2,
        "both rows are marked grabbed"
    );

    fake.state().grab_status.insert("d".into(), 409);
    let failing = rows(vec![release("Film C", "c", 1), release("Film D", "d", 1)]);
    h.effects.clear();
    h.workflows.confirm_grab(&failing, &no_match);
    h.confirm();
    h.until(finished).await;
    assert_eq!(top(&h), "progress");
    let shown = h.text();
    assert!(shown.contains("Grab complete with failures"), "{shown}");
    assert!(
        shown.contains("Prowlarr rejected the grab (HTTP 409)"),
        "{shown}"
    );
    assert_eq!(fake.posts().len(), 4, "a failure does not abort the batch");
    assert_eq!(h.workflows.exit_code(), 1);
    h.press(&[key(KeyCode::Enter)]);
    assert_eq!(top(&h), "main");
}

// Oracle: test_lost_grab_acknowledgment_is_reported_without_replaying_target
// and test_safe_failure_reasons_wrap_at_80_columns_with_scrollbars.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_outcome_keeps_its_whole_reason_and_is_never_replayed() {
    let fake = Fake::start().await;
    fake.state()
        .grab_status
        .insert("fixture-private-guid".into(), 502);
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![
        release("Film A", "fixture-private-guid", 1),
        release("Film B", "b", 2),
    ]);
    h.workflows.confirm_grab(&picks, &no_match);
    h.confirm();
    h.until(finished).await;
    assert_eq!(fake.posts().len(), 2, "the unknown POST is not replayed");
    let shown = h.screen();
    assert!(
        shown
            .iter()
            .all(|line| crate::formatting::cell_len(line) <= 80)
    );
    let squashed: String = shown
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        squashed.contains("check Prowlarr history before retrying"),
        "{squashed}"
    );
    let batch = h.workflows.grabs().batch().cloned().expect("batch");
    let report = grab_report_lines(&batch).join("\n");
    assert!(report.contains("outcome is unknown") && !report.contains("fixture-private-guid"));
    // The reason hangs under the title, past the glyph and label columns.
    let Some(Modal::GrabProgress(progress)) = h.workflows.modals().top() else {
        panic!("progress")
    };
    let body = progress.body(
        crate::tui::presentation::dialog_width(80)
            - crate::tui::presentation::TuiWidth::DIALOG_CHROME,
        80,
    );
    let reason: Vec<_> = body
        .iter()
        .map(crate::tui::presentation::plain)
        .skip_while(|line| !line.contains("Prowlarr returned HTTP 502"))
        .take_while(|line| line.starts_with(' '))
        .collect();
    assert!(
        !reason.is_empty() && reason.iter().all(|line| line.starts_with("      ")),
        "{reason:?}"
    );
}

// Oracle: test_q_mid_batch_raises_the_guard_and_quit_now_drops_the_queue and
// test_ctrl_q_does_not_stack_a_second_quit_guard.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quit_now_lets_the_request_in_flight_finish_and_drops_the_queue() {
    let fake = Fake::start().await;
    fake.hold_grabs();
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![release("Film A", "a", 1), release("Film B", "b", 2)]);
    h.workflows.confirm_grab(&picks, &no_match);
    h.confirm();
    fake.wait_grabs(1).await;
    assert_eq!(top(&h), "progress");
    h.press(&[ch('q')]);
    assert_eq!(top(&h), "guard");
    let effects = h.workflows.quit_guarded();
    assert!(effects.is_empty());
    let guards = h
        .workflows
        .modals()
        .iter()
        .filter(|m| matches!(m, Modal::QuitGuard(_)))
        .count();
    assert_eq!(guards, 1, "Ctrl+Q never stacks a second guard");
    assert!(
        h.text()
            .contains("0 of 2 grabs sent · 1 request in flight · 1 queued")
    );
    h.press(&[key(KeyCode::Esc)]);
    assert_eq!(top(&h), "progress");
    let batch = h.workflows.grabs().batch().cloned().expect("batch");
    assert!(!batch.abort());
    h.press(&[ch('q'), ch('q')]);
    assert!(batch.abort() && h.workflows.grabs().quit_after());
    assert_eq!(exits(&h), 0, "the request in flight finishes first");
    fake.grab_permits.add_permits(1);
    h.until(finished).await;
    assert_eq!(batch.outcomes(), [Some(Ok(())), None]);
    assert_eq!(batch.states(), [RowGrab::Grabbed, RowGrab::NotSent]);
    assert_eq!(exits(&h), 1);
    assert_eq!(h.workflows.exit_code(), 1, "a dropped row is not a success");
    assert_eq!(fake.posts().len(), 1);
}

// Oracle: test_keep_working_undoes_wait_then_quit and
// test_all_success_under_the_quit_guard_closes_on_keep_working.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_working_undoes_wait_then_quit() {
    let fake = Fake::start().await;
    fake.hold_grabs();
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![release("Film A", "a", 1)]);
    h.workflows.confirm_grab(&picks, &no_match);
    h.confirm();
    fake.wait_grabs(1).await;
    h.effects.extend(h.workflows.quit_guarded());
    h.press(&[key(KeyCode::Enter)]);
    assert!(h.workflows.grabs().quit_after());
    h.effects.extend(h.workflows.quit_guarded());
    h.press(&[key(KeyCode::Esc)]);
    assert!(!h.workflows.grabs().quit_after());
    // Finish all-success under a fresh guard: progress is covered, so it
    // stays until the guard closes.
    h.effects.extend(h.workflows.quit_guarded());
    fake.grab_permits.add_permits(1);
    h.until(finished).await;
    assert_eq!(top(&h), "guard");
    h.press(&[key(KeyCode::Esc)]);
    assert_eq!(top(&h), "main");
    assert_eq!(exits(&h), 0);
}

// Oracle: test_d_while_a_batch_runs_reopens_its_progress and
// test_session_grab_log_keeps_failures_and_updates_running_rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn progress_reopens_and_the_log_shows_every_batch() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 120, 40);
    assert!(h.workflows.show_log().iter().any(
        |e| matches!(e, Effect::Notify { message, .. } if message == "no grabs yet this session")
    ));
    fake.state().grab_status.insert("bad".into(), 409);
    h.workflows
        .confirm_grab(&rows(vec![release("Failing Film", "bad", 1)]), &no_match);
    h.confirm();
    h.until(finished).await;
    h.press(&[key(KeyCode::Esc)]);
    fake.hold_grabs();
    h.effects.clear();
    h.workflows.confirm_grab(
        &rows(vec![release("Film A", "a", 1), release("Film B", "b", 2)]),
        &no_match,
    );
    h.confirm();
    fake.wait_grabs(2).await;
    h.until(|h| {
        h.workflows
            .grabs()
            .batch()
            .is_some_and(|b| b.snapshot().in_flight.is_some())
    })
    .await;
    h.press(&[key(KeyCode::Esc)]);
    assert_eq!(top(&h), "main");
    assert!(h.workflows.grabs().running());
    h.workflows.show_progress();
    h.workflows.show_progress();
    assert_eq!(h.workflows.modals().len(), 1, "one progress dialog");
    assert!(h.workflows.animating());
    assert!(h.workflows.tick());
    h.press(&[key(KeyCode::Esc)]);
    assert!(!h.workflows.animating(), "a hidden dialog needs no ticks");
    h.workflows.show_log();
    let body = h.text();
    assert!(body.contains("Batch 1") && body.contains("Batch 2"));
    assert!(body.contains("✗ failed") && body.contains("Prowlarr rejected the grab (HTTP 409)"));
    assert!(body.contains("· sending") && body.contains("· pending"));
    assert!(body.contains("Total: 0 grabbed · 1 failed · 0 dropped · 1 sending · 1 pending"));
    h.press(&[ch('D')]);
    assert_eq!(top(&h), "main");
    fake.grab_permits.add_permits(2);
    h.until(finished).await;
    assert_eq!(h.workflows.grabs().reports().len(), 2);
}

// Oracle: test_shared_grab_target_is_sent_once_per_confirmed_batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_target_is_sent_once() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let picks = rows(vec![
        release("Film A", "same", 1),
        release("Film B", "same", 1),
    ]);
    h.workflows.confirm_grab(&picks, &no_match);
    let shown = h.text();
    assert!(shown.contains("Grab 1 release?"));
    let squashed: String = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        squashed.contains("Result 2 shares a Prowlarr target with result 1;"),
        "{squashed}"
    );
    assert!(fake.posts().is_empty());
    h.press(&[ch('y')]);
    h.until(finished).await;
    assert_eq!(fake.posts(), [json!({"guid": "same", "indexerId": 1})]);
    let batch = h.workflows.grabs().batch().cloned().expect("batch");
    assert_eq!(
        (
            batch.sent(),
            batch.grabbed(),
            batch.failed().len(),
            batch.dropped()
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(batch.picks().len(), 2);
}

// Oracle: test_r5_grab_dialogs_span_the_screen_below_120.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grab_dialogs_span_the_screen_below_120_and_stay_96_above() {
    let fake = Fake::start().await;
    for (width, left, right) in [(80u16, 1usize, 78usize), (140, 22, 117)] {
        let mut h = Harness::new(&fake, false, width, 30);
        h.workflows
            .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &no_match);
        let shown = h.screen();
        let edge = shown
            .iter()
            .find(|line| line.contains('╭'))
            .expect("top border");
        let start = edge.chars().position(|c| c == '╭').expect("left");
        let end = edge.chars().position(|c| c == '╮').expect("right");
        assert_eq!((start, end), (left, right), "{width}");
    }
}

/// Wait until the worker has marked `batch` done, delivering nothing.
async fn worker_done(batch: &GrabBatch) {
    tokio::time::timeout(crate::tui::dialogs::fake::PROMPT, async {
        while !batch.done() {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the worker finishes");
}

// R1: a finish still in the mailbox is not a finish. Until the foreground
// applies A's `Finished`, A runs: no second batch starts, and a later
// batch's "wait, then quit" cannot be taken by A's finish. (Quitting
// meanwhile needs no guard: see the test below.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finish_still_in_the_mailbox_keeps_its_batch_running() {
    let fake = Fake::start().await;
    fake.hold_grabs();
    fake.state().grab_status.insert("b".into(), 502);
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &no_match);
    h.confirm();
    let a = h.workflows.grabs().batch().cloned().expect("batch A");
    fake.wait_grabs(1).await;
    fake.grab_permits.add_permits(1);
    worker_done(&a).await;

    assert!(
        h.workflows.grabs().running(),
        "A runs until its finish is applied"
    );
    assert_eq!(top(&h), "progress", "A's progress stays until its finish");
    // A misrouted confirmation starts nothing while A runs.
    h.workflows
        .confirm_grab(&rows(vec![release("Film B", "b", 2)]), &no_match);
    h.confirm();
    assert_eq!(h.workflows.grabs().reports().len(), 1);
    assert_eq!(top(&h), "progress");

    h.until(|h| !h.workflows.grabs().running()).await;
    assert!(
        h.effects
            .iter()
            .any(|e| matches!(e, Effect::GrabFinished(b) if Arc::ptr_eq(b, &a)))
    );
    assert_eq!(exits(&h), 0);
    assert_eq!(top(&h), "main", "an all-success batch closes its progress");

    // B: held, then an unknown outcome; waiting quits only after B.
    h.effects.clear();
    h.workflows
        .confirm_grab(&rows(vec![release("Film B", "b", 2)]), &no_match);
    h.confirm();
    let b = h.workflows.grabs().batch().cloned().expect("batch B");
    assert!(!Arc::ptr_eq(&a, &b));
    fake.wait_grabs(2).await;
    h.effects.extend(h.workflows.quit_guarded());
    h.press(&[key(KeyCode::Enter)]);
    assert!(h.workflows.grabs().quit_after());
    // A late duplicate of A's finish or progress acts on nothing.
    h.effects.clear();
    h.effects
        .extend(h.workflows.apply(WorkflowMsg::Grab(GrabMsg::Progressed)));
    h.effects.extend(
        h.workflows
            .apply(WorkflowMsg::Grab(GrabMsg::Finished(a.clone()))),
    );
    assert!(h.effects.is_empty(), "{:?}", h.effects);
    assert!(h.workflows.grabs().running());
    fake.grab_permits.add_permits(1);
    h.until(|h| !h.workflows.grabs().running()).await;
    assert_eq!(exits(&h), 1);
    assert_eq!(
        h.workflows.exit_code(),
        1,
        "an unknown outcome is not a success"
    );
    let err = b.outcomes()[0]
        .clone()
        .expect("B was sent")
        .expect_err("B failed");
    assert_eq!(err.outcome, GrabOutcome::Unknown);
    assert!(err.message.contains("grab outcome is unknown"), "{err}");
    assert_eq!(fake.posts().len(), 2, "A once, B once: nothing replayed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_retains_typed_unknown_and_rejected_grab_outcomes() {
    let fake = Fake::start().await;
    {
        let mut state = fake.state();
        state.grab_status.insert("rejected-guid".into(), 409);
        state.grab_status.insert("unknown-guid".into(), 502);
    }
    let mut h = Harness::new(&fake, false, 80, 24);
    let mut uncertain = release("Film Unknown", "unknown-guid", 1);
    uncertain.info_hash = Some("a".repeat(40));
    let picks = rows(vec![
        release("Film Ok", "ok-guid", 1),
        release("Film Rejected", "rejected-guid", 1),
        uncertain,
    ]);
    h.workflows.confirm_grab(&picks, &no_match);
    h.confirm();
    h.until(finished).await;

    let batch = h.workflows.grabs().batch().cloned().expect("batch");
    let outcomes = batch.outcomes();
    assert_eq!(outcomes.len(), 3);
    assert_eq!(outcomes[0], Some(Ok(())));
    let rejected = outcomes[1]
        .as_ref()
        .expect("rejected row sent")
        .as_ref()
        .expect_err("409 is an error");
    assert_eq!(rejected.outcome, GrabOutcome::Rejected);
    assert!(rejected.message.contains("HTTP 409"), "{rejected}");
    let unknown = outcomes[2]
        .as_ref()
        .expect("unknown row sent")
        .as_ref()
        .expect_err("502 is an error");
    assert_eq!(unknown.outcome, GrabOutcome::Unknown);
    assert!(unknown.message.contains("HTTP 502"), "{unknown}");

    assert_eq!(batch.snapshot().outcomes, outcomes);
    let failed = batch.failed();
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0].1.outcome, GrabOutcome::Rejected);
    assert_eq!(failed[1].1.outcome, GrabOutcome::Unknown);

    let report = grab_report_lines(&batch).join("\n");
    assert!(report.contains("1 grabbed, 2 failed"), "{report}");
    assert!(
        report.contains("Film Rejected") && report.contains("HTTP 409"),
        "{report}"
    );
    assert!(
        report.contains("Film Unknown") && report.contains("HTTP 502"),
        "{report}"
    );
    h.press(&[key(KeyCode::Esc)]);
    // Different titles, same POST targets. A definite rejection is not a repeat.
    let mut mirror = release("Mirror", "another-guid", 2);
    mirror.info_hash = Some("A".repeat(40));
    let aliases = rows(vec![
        release("Renamed One", "ok-guid", 1),
        release("Renamed Two", "rejected-guid", 1),
        release("Renamed Three", "unknown-guid", 1),
        release("Different indexer", "ok-guid", 2),
        mirror,
    ]);
    h.workflows.confirm_grab(&aliases, &no_match);
    let review = h.text();
    // The trailing spaces exclude additional labels in either warning.
    assert!(
        review.contains("⚠ Previous outcome unknown: 3, 5 "),
        "{review}"
    );
    assert!(
        review.contains("⚠ Already grabbed this session: 1 "),
        "{review}"
    );
    assert!(review.contains("Check Prowlarr history"), "{review}");
    assert!(!review.contains("-guid"));
    assert_eq!(fake.posts().len(), 3);
}

// The guard answered after the batch finished under it quits at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quit_now_after_the_batch_finished_under_the_guard_exits() {
    let fake = Fake::start().await;
    fake.hold_grabs();
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &no_match);
    h.confirm();
    fake.wait_grabs(1).await;
    h.effects.extend(h.workflows.quit_guarded());
    fake.grab_permits.add_permits(1);
    h.until(|h| !h.workflows.grabs().running()).await;
    assert_eq!((top(&h), exits(&h)), ("guard", 0));
    h.press(&[ch('q')]);
    assert_eq!(exits(&h), 1);
    assert_eq!(h.workflows.exit_code(), 0);
}

// R2 / oracle `quit_guarded`: `batch is None or batch.done` quits at once.
// A batch its worker has finished needs no guard, even before the
// foreground applies its `Finished` (the screen already shows the result);
// it still runs for exclusion, so no second batch starts meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_after_the_worker_finished_needs_no_guard() {
    let fake = Fake::start().await;
    fake.hold_grabs();
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &no_match);
    h.confirm();
    let a = h.workflows.grabs().batch().cloned().expect("batch A");
    fake.wait_grabs(1).await;
    fake.grab_permits.add_permits(1);
    worker_done(&a).await;
    assert!(
        h.workflows.grabs().running(),
        "A's finish is not applied yet"
    );

    // `q` from the progress dialog and the app's quit shortcut alike.
    h.press(&[ch('q')]);
    assert_eq!((top(&h), exits(&h)), ("progress", 1), "no guard: quit now");
    assert!(matches!(&h.workflows.quit_guarded()[..], [Effect::Exit]));
    assert_eq!(top(&h), "progress");
    assert_eq!(h.workflows.exit_code(), 0, "the finished batch succeeded");

    // A guard opened while the POST ran, answered after the worker
    // finished: waiting has nothing left to wait for.
    let fake = Fake::start().await;
    fake.hold_grabs();
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &no_match);
    h.confirm();
    let a = h.workflows.grabs().batch().cloned().expect("batch A");
    fake.wait_grabs(1).await;
    assert!(h.workflows.quit_guarded().is_empty());
    assert_eq!(top(&h), "guard");
    fake.grab_permits.add_permits(1);
    worker_done(&a).await;
    h.press(&[key(KeyCode::Enter)]);
    assert_eq!(exits(&h), 1, "wait, then quit: A is already done");
}

#[test]
fn confirm_grab_warns_when_multiple_picks_are_the_same_film_or_episode() {
    let fake_rows = rows(vec![
        release("Dune.Part.Two.2024.2160p.WEB-DL", "g1", 1),
        release("Dune.Part.Two.2024.1080p.BluRay", "g2", 1),
        release("Severance.S02E01.2160p.WEB-DL", "g3", 1),
        release("Severance.S02E01.1080p.WEB-DL", "g4", 1),
        release("Other.Movie.2024.1080p.WEB-DL", "g5", 1),
    ]);
    let confirm = ConfirmGrab::new(fake_rows, vec![], vec![None; 5], RepeatGrabs::default());
    let text: String = confirm
        .body(90)
        .into_iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("⚠ 2 picks are the same film"), "{text}");
    assert!(text.contains("⚠ 2 picks are the same episode"), "{text}");

    let distinct = rows(vec![
        release("Dune.Part.Two.2024.2160p.WEB-DL", "g1", 1),
        release("Other.Movie.2024.1080p.WEB-DL", "g2", 1),
    ]);
    let confirm_distinct =
        ConfirmGrab::new(distinct, vec![], vec![None; 2], RepeatGrabs::default());
    let distinct_text: String = confirm_distinct
        .body(90)
        .into_iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !distinct_text.contains("picks are the same"),
        "{distinct_text}"
    );
}
