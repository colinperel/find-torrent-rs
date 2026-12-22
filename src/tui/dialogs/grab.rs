//! The grab dialogs: confirmation, progress, the session log and the quit
//! guard. They share one width rule and wrap to that width in cells.
//!
//! Below 120 columns a grab dialog is the screen less one cell each side;
//! from 120 it stays 96. The scroll area always reserves its scrollbar
//! column, so a batch long enough to scroll keeps the same line width and no
//! pre-wrapped line rewraps.

use std::collections::BTreeMap;
use std::sync::Arc;

use crossterm::event::KeyCode;
use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
};

use super::chrome::{Scroll, Sheet, SheetSpec, percent};
use crate::formatting::{
    ellipsize_middle, shared_target_note, shared_target_omissions, terminal_text,
};
use crate::results::{Suspicion, suspicion};
use crate::search::ScheduleStatus;
use crate::titles::{MediaKind, duplicate_media_counts};
use crate::tui::footer::BACK_KEYS;
use crate::tui::grabbing::{GrabBatch, RepeatGrabs, RowGrab, failure_reason, grab_row_label};
use crate::tui::presentation::{
    BOLD, ERROR, LIB_GLYPH, MUTED, REVERSED, SPINNER_FRAMES, SUCCESS, TuiWidth, WARNING,
    dialog_summary, dialog_width, hanging_indent, key_hints, line_width, release_meta,
    suspect_warning, wrap_text,
};
use crate::tui::state::ResultRow;

const LABEL: Style = Style::new()
    .fg(Color::Cyan)
    .add_modifier(ratatui::style::Modifier::BOLD);
const SENDING: Style = Style::new().fg(Color::Magenta);
/// Button minimum width and the margins around buttons.
const BUTTON_CELLS: usize = 12;

/// A grab dialog's sheet: dialog width, left padding, a stable gutter, and
/// the scroll area capped at 60% of the screen height.
fn grab_spec(screen: Rect, title: Line<'static>, footer: Vec<Line<'static>>) -> SheetSpec {
    SheetSpec {
        width: dialog_width(usize::from(screen.width)),
        pad: (1, 0),
        gutter: true,
        title: vec![title],
        body_cap: percent(screen.height, 60),
        footer,
    }
}

/// The text inside a grab dialog: its width less the chrome.
pub(super) fn inner_width(screen: u16) -> usize {
    dialog_width(usize::from(screen)).saturating_sub(TuiWidth::DIALOG_CHROME)
}

fn push(lines: &mut Vec<Line<'static>>, wrapped: Vec<Line<'static>>) {
    lines.extend(wrapped);
}

fn label_lead(row: &ResultRow) -> Line<'static> {
    Line::from(Span::styled(format!("{:>3}  ", grab_row_label(row)), LABEL))
}

fn shared_notes(shared: &[(ResultRow, ResultRow)], width: usize) -> Vec<Line<'static>> {
    shared
        .iter()
        .flat_map(|(omitted, kept)| {
            let note = shared_target_note(grab_row_label(omitted), grab_row_label(kept));
            wrap_text(&Line::styled(note, WARNING), width)
        })
        .collect()
}

fn duplicate_media_notes(duplicates: &[(MediaKind, usize)], width: usize) -> Vec<Line<'static>> {
    duplicates
        .iter()
        .flat_map(|&(kind, count)| {
            let noun = match kind {
                MediaKind::Film => "film",
                MediaKind::Episode => "episode",
            };
            let note = format!("⚠ {count} picks are the same {noun}");
            wrap_text(&Line::styled(note, WARNING), width)
        })
        .collect()
}

/// Glyph, status word and style for one batch row.
/// A queued row behind an abort is already as good as dropped.
fn grab_status(state: &RowGrab, abort: bool) -> (&'static str, &'static str, Style) {
    match state {
        RowGrab::Grabbed => ("✓", "grabbed", SUCCESS),
        RowGrab::Failed(_) => ("✗", "failed", ERROR),
        RowGrab::Sending => ("·", "sending", SENDING),
        RowGrab::NotSent => ("·", "dropped", MUTED),
        RowGrab::Queued if abort => ("·", "dropped", MUTED),
        RowGrab::Queued => ("·", "pending", MUTED),
    }
}

/// The end of a Prowlarr reason is usually the remedy; never cut it.
fn grab_failure(reason: &str, indent: usize, width: usize) -> Vec<Line<'static>> {
    hanging_indent(
        &Line::raw(" ".repeat(indent)),
        &Line::styled(terminal_text(reason), ERROR),
        width,
    )
}

// ── confirmation ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConfirmFocus {
    Body,
    Cancel,
    Confirm,
}

/// Building the buffer is not proof that the terminal received it.
#[derive(PartialEq, Eq)]
enum Review {
    Hidden,
    Rendered(Rect),
    Painted(Rect),
}

#[derive(PartialEq, Eq)]
enum AirdateCheck {
    Off,
    Pending,
    Unavailable,
    Checked,
}

/// The confirm key differs from the opener; focus starts on Cancel.
/// Only a successful paint of this dialog enables an affirmative answer.
pub struct ConfirmGrab {
    send: Vec<ResultRow>,
    shared: Vec<(ResultRow, ResultRow)>,
    matches: Vec<Option<String>>,
    duplicate_media: Vec<(MediaKind, usize)>,
    same_season: Vec<(crate::titles::SeasonKey, usize)>,
    repeats: RepeatGrabs,
    airdates: AirdateCheck,
    review: Review,
    focus: ConfirmFocus,
    scroll: Scroll,
}

/// What a key did to the confirmation.
pub(super) enum ConfirmReply {
    Stay,
    Answer(bool),
}

impl ConfirmGrab {
    pub(in crate::tui) fn new(
        send: Vec<ResultRow>,
        shared: Vec<(ResultRow, ResultRow)>,
        matches: Vec<Option<String>>,
        repeats: RepeatGrabs,
    ) -> Self {
        let mut seasons = std::collections::BTreeMap::new();
        for key in send.iter().filter_map(|row| row.season.as_ref()) {
            *seasons.entry(key.clone()).or_insert(0) += 1;
        }
        let same_season = seasons
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .collect();
        let duplicate_media = duplicate_media_counts(
            send.iter()
                .map(|row| (row.group.as_ref(), row.release.title.as_str())),
        );
        Self {
            send,
            shared,
            matches,
            duplicate_media,
            same_season,
            repeats,
            airdates: AirdateCheck::Off,
            review: Review::Hidden,
            focus: ConfirmFocus::Cancel,
            scroll: Scroll::default(),
        }
    }

    /// A lookup can start or finish after the selection was frozen. Check
    /// those exact targets, even if the new evidence hides them in the table.
    pub(super) fn update_airdates(&mut self, status: &ScheduleStatus, today: time::Date) -> bool {
        let check = match status {
            ScheduleStatus::NotRequested => AirdateCheck::Off,
            ScheduleStatus::Pending => AirdateCheck::Pending,
            ScheduleStatus::Failed(_) | ScheduleStatus::NoMatch => AirdateCheck::Unavailable,
            ScheduleStatus::Available(_) => AirdateCheck::Checked,
        };
        // A search generation requests at most one schedule.
        if self.airdates == check {
            return false;
        }
        self.airdates = check;
        if let Some(schedule) = status.available() {
            for row in &mut self.send {
                row.suspect = suspicion(&row.release, Some(schedule), today);
            }
        }
        self.reset_review();
        true
    }

    /// A library scan or a schedule for an owned pack can finish after
    /// the dialog opens. Only a changed warning needs a new decision.
    pub(super) fn update_ownership(
        &mut self,
        lookup: impl Fn(&crate::models::Release) -> Option<String>,
    ) {
        let matches: Vec<_> = self.send.iter().map(|row| lookup(&row.release)).collect();
        if self.matches != matches {
            self.matches = matches;
            self.reset_review();
        }
    }

    fn reset_review(&mut self) {
        self.review = Review::Hidden;
        self.focus = ConfirmFocus::Cancel;
        self.scroll = Scroll::default();
    }

    pub(super) fn into_plan(self) -> (Vec<ResultRow>, Vec<(ResultRow, ResultRow)>) {
        (self.send, self.shared)
    }

    pub fn title_text(&self) -> String {
        let count = self.send.len();
        format!("Grab {count} release{}?", if count == 1 { "" } else { "s" })
    }

    /// The body at `width` cells, as the oracle's `body()`.
    pub fn body(&self, width: usize) -> Vec<Line<'static>> {
        let mut body = Vec::new();
        if self.airdates == AirdateCheck::Unavailable {
            body.extend(wrap_text(
                &Line::styled(
                    "⚠ Air dates unavailable. Check the episode before grabbing.",
                    WARNING,
                ),
                width,
            ));
        } else if self
            .send
            .iter()
            .any(|row| matches!(row.suspect, Some(Suspicion::Unaired(_))))
        {
            body.extend(wrap_text(
                &Line::styled(
                    "⚠ Selection includes an unaired episode.",
                    WARNING.patch(BOLD),
                ),
                width,
            ));
        }
        for (labels, message) in [
            (&self.repeats.unknown, "Previous outcome unknown"),
            (&self.repeats.grabbed, "Already grabbed this session"),
        ] {
            if !labels.is_empty() {
                let note = format!("⚠ {message}: {}", labels.join(", "));
                body.extend(wrap_text(&Line::styled(note, WARNING.patch(BOLD)), width));
            }
        }
        if !self.repeats.unknown.is_empty() {
            body.extend(wrap_text(
                &Line::styled("Check Prowlarr history before retrying.", WARNING),
                width,
            ));
        }
        for (key, count) in &self.same_season {
            let year = key.year.map(|y| format!(" ({y})")).unwrap_or_default();
            body.extend(wrap_text(
                &Line::styled(
                    format!(
                        "{count} picks for the same season: {}{year} S{:02}. Contents not compared.",
                        terminal_text(&key.name),
                        key.season
                    ),
                    WARNING,
                ),
                width,
            ));
        }
        push(&mut body, shared_notes(&self.shared, width));
        push(
            &mut body,
            duplicate_media_notes(&self.duplicate_media, width),
        );
        if !body.is_empty() {
            body.push(Line::default());
        }
        for (row, library) in self.send.iter().zip(&self.matches) {
            // The whole title and the numbers the decision is made on: a long
            // line wraps under the title, it is never cut.
            let lead = label_lead(row);
            let hang = Line::raw(" ".repeat(line_width(&lead)));
            push(
                &mut body,
                hanging_indent(&lead, &Line::raw(terminal_text(&row.release.title)), width),
            );
            push(
                &mut body,
                hanging_indent(&hang, &release_meta(&row.release), width),
            );
            if let Some(library) = library {
                let text = format!("{LIB_GLYPH} owned — {}", terminal_text(library));
                push(
                    &mut body,
                    hanging_indent(&hang, &Line::styled(text, WARNING), width),
                );
            }
            if let Some(suspect) = &row.suspect {
                push(
                    &mut body,
                    hanging_indent(&hang, &suspect_warning(suspect), width),
                );
            }
        }
        body.push(Line::default());
        let releases: Vec<&crate::models::Release> =
            self.send.iter().map(|row| &*row.release).collect();
        let flagged = self.matches.iter().filter(|m| m.is_some()).count();
        let suspect = self.send.iter().filter(|row| row.suspect.is_some()).count();
        push(
            &mut body,
            wrap_text(&dialog_summary(&releases, flagged, suspect), width),
        );
        body.push(Line::default());
        body
    }

    /// The button row: `n cancel` then `y grab N`, right-aligned, with the
    /// focused button reversed.
    fn buttons(&self, width: usize) -> Line<'static> {
        if self.airdates == AirdateCheck::Pending {
            let mut waiting = key_hints([("n", "cancel")]);
            waiting.push_span(Span::styled("  checking air dates…", MUTED));
            return waiting;
        }
        let count = self.send.len();
        let button = |hint: Line<'static>, focused: bool| {
            let label = line_width(&hint);
            let cells = BUTTON_CELLS.max(label + 2);
            let left = (cells - label) / 2;
            let mut spans = vec![Span::raw(" ".repeat(left))];
            spans.extend(hint.spans);
            spans.push(Span::raw(" ".repeat(cells - label - left)));
            if focused {
                for span in &mut spans {
                    span.style = span.style.patch(BOLD).patch(REVERSED);
                }
            }
            (spans, cells)
        };
        let (cancel, cancel_cells) = button(
            key_hints([("n", "cancel")]),
            self.focus == ConfirmFocus::Cancel,
        );
        let (confirm, confirm_cells) = button(
            key_hints([("y", format!("grab {count}"))]),
            self.focus == ConfirmFocus::Confirm,
        );
        // One margin cell around each button and two padding cells on the right.
        let used = 1 + cancel_cells + 1 + confirm_cells + 1 + 2;
        let mut spans = vec![Span::raw(" ".repeat(width.saturating_sub(used) + 1))];
        spans.extend(cancel);
        spans.push(Span::raw(" "));
        spans.extend(confirm);
        Line::from(spans)
    }

    pub(super) fn sheet(&self, screen: Rect) -> (Sheet, bool) {
        let width = dialog_width(usize::from(screen.width)).saturating_sub(3);
        let title = Line::styled(self.title_text(), BOLD);
        let buttons = self.buttons(width);
        let fits = buttons.width() <= width && title.width() <= width;
        let sheet = grab_spec(screen, title, vec![buttons]).layout(screen, |w| self.body(w));
        let visible = self.airdates != AirdateCheck::Pending && fits && sheet.body_rows() > 0;
        (sheet, visible)
    }

    pub(super) fn draw(&mut self, buf: &mut ratatui::buffer::Buffer, screen: Rect) {
        let (sheet, visible) = self.sheet(screen);
        sheet.draw(buf, &mut self.scroll);
        self.review = if visible {
            Review::Rendered(screen)
        } else {
            Review::Hidden
        };
    }

    #[cfg(unix)]
    pub(in crate::tui) fn hide(&mut self) {
        self.review = Review::Hidden;
    }

    #[cfg(unix)]
    pub(in crate::tui) fn hidden(&self) -> bool {
        self.review == Review::Hidden
    }

    pub(super) fn painted(&mut self) {
        if let Review::Rendered(screen) = self.review {
            self.review = Review::Painted(screen);
        }
    }

    /// An unmodified key (see [`super::plain`]). The body is a focus stop
    /// whether or not it scrolls, so Shift+Tab, Enter from Cancel answers
    /// nothing; Enter acts only on a focused button.
    pub(super) fn key(&mut self, code: KeyCode, screen: Rect) -> ConfirmReply {
        use ConfirmFocus::{Body, Cancel, Confirm};
        match (code, self.focus) {
            (KeyCode::Char('y'), _) | (KeyCode::Enter, Confirm)
                if self.review == Review::Painted(screen) =>
            {
                ConfirmReply::Answer(true)
            }
            (KeyCode::Char('n') | KeyCode::Esc, _) | (KeyCode::Enter, Cancel) => {
                ConfirmReply::Answer(false)
            }
            (KeyCode::Tab | KeyCode::BackTab, _) if self.airdates == AirdateCheck::Pending => {
                ConfirmReply::Stay
            }
            (KeyCode::Tab, focus) => {
                self.focus = match focus {
                    Body => Cancel,
                    Cancel => Confirm,
                    Confirm => Body,
                };
                ConfirmReply::Stay
            }
            (KeyCode::BackTab, focus) => {
                self.focus = match focus {
                    Body => Confirm,
                    Cancel => Body,
                    Confirm => Cancel,
                };
                ConfirmReply::Stay
            }
            (code, Body) => {
                let (sheet, _) = self.sheet(screen);
                self.scroll.key(code, sheet.body_rows(), sheet.body_len());
                ConfirmReply::Stay
            }
            _ => ConfirmReply::Stay,
        }
    }
}

// ── progress ─────────────────────────────────────────────────────────

/// Per-row progress for a running batch. Esc hides it; the batch continues.
pub struct GrabProgress {
    batch: Arc<GrabBatch>,
    spinner_frame: usize,
    scroll: Scroll,
}

impl GrabProgress {
    pub(crate) fn new(batch: Arc<GrabBatch>) -> Self {
        Self {
            batch,
            spinner_frame: 0,
            scroll: Scroll::default(),
        }
    }

    pub fn batch(&self) -> &Arc<GrabBatch> {
        &self.batch
    }

    /// Advance the spinner while a row is sending; `true` when it moved.
    pub(super) fn tick(&mut self) -> bool {
        let snap = self.batch.snapshot();
        if snap.done || snap.in_flight.is_none() {
            return false;
        }
        self.spinner_frame = (self.spinner_frame + 1) % SPINNER_FRAMES.len();
        true
    }

    #[cfg(test)]
    pub(super) fn animating(&self) -> bool {
        let snap = self.batch.snapshot();
        !snap.done && snap.in_flight.is_some()
    }

    /// The rows and footer at `inner` cells on a `screen`-wide terminal.
    pub fn body(&self, inner: usize, screen: u16) -> Vec<Line<'static>> {
        let snap = self.batch.snapshot();
        // Below 100 the glyph alone: the summary line under the rows already
        // spells the states out, and the word column cost the title 10 cells.
        let worded = usize::from(screen) >= TuiWidth::COMFORTABLE;
        let mut text = vec![Line::default()];
        for (row, row_state) in self.batch.rows().iter().zip(&snap.states) {
            let (mut glyph, status, style) = grab_status(row_state, snap.abort);
            if status == "sending" {
                glyph = SPINNER_FRAMES[self.spinner_frame];
            }
            let state = format!("{glyph} {status}");
            let mut lead = Line::from(Span::styled(
                if worded {
                    format!("{state:<11}")
                } else {
                    glyph.to_owned()
                },
                style,
            ));
            lead.spans.extend(label_lead(row).spans);
            let indent = line_width(&lead);
            // The full inner width first; a middle cut only past it, so the
            // release group at the end survives.
            let title = ellipsize_middle(
                &terminal_text(&row.release.title),
                inner.saturating_sub(indent),
            );
            lead.push_span(title);
            text.push(lead);
            if let RowGrab::Failed(error) = row_state {
                text.extend(grab_failure(failure_reason(error), indent, inner));
            }
        }
        text.push(Line::default());
        let footer = if snap.done {
            let mut summary = format!(
                "✓ {} grabbed · ✗ {} failed",
                snap.grabbed(),
                snap.failed_count()
            );
            if snap.dropped() > 0 {
                summary += &format!(" · {} not sent", snap.dropped());
            }
            if !self.batch.shared().is_empty() {
                summary += &format!(" · {}", shared_target_omissions(self.batch.shared().len()));
            }
            format!("{summary} — Enter or {BACK_KEYS} closes")
        } else {
            format!("{BACK_KEYS} hides this — the batch keeps running, d in results reopens it")
        };
        text.extend(wrap_text(&Line::styled(footer, MUTED), inner));
        text
    }

    pub(super) fn sheet(&self, screen: Rect) -> Sheet {
        let title = Line::styled(self.batch.title(), BOLD);
        grab_spec(screen, title, Vec::new()).layout(screen, |w| self.body(w, screen.width))
    }

    pub(super) fn scroll_mut(&mut self) -> &mut Scroll {
        &mut self.scroll
    }
}

// ── session log ──────────────────────────────────────────────────────

/// All confirmed grabs in the session, including the running batch.
pub struct GrabLog {
    reports: Vec<Arc<GrabBatch>>,
    scroll: Scroll,
}

impl GrabLog {
    pub(crate) fn new(reports: Vec<Arc<GrabBatch>>) -> Self {
        Self {
            reports,
            scroll: Scroll::default(),
        }
    }

    pub fn body(&self, width: usize) -> Vec<Line<'static>> {
        let mut text = vec![Line::default()];
        let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
        for (number, batch) in self.reports.iter().enumerate() {
            let snap = batch.snapshot();
            let title = Line::styled(format!("Batch {} — {}", number + 1, snap.title()), BOLD);
            text.extend(wrap_text(&title, width));
            for (row, state) in batch.rows().iter().zip(&snap.states) {
                let (glyph, status, style) = grab_status(state, snap.abort);
                *totals.entry(status).or_default() += 1;
                let mut lead = Line::from(Span::styled(format!("{glyph} {status:<7} "), style));
                lead.spans.extend(label_lead(row).spans);
                let title = Line::raw(terminal_text(&row.release.title));
                text.extend(hanging_indent(&lead, &title, width));
                if let RowGrab::Failed(error) = state {
                    text.extend(grab_failure(
                        failure_reason(error),
                        line_width(&lead),
                        width,
                    ));
                }
            }
            text.extend(shared_notes(batch.shared(), width));
            *totals.entry("omitted").or_default() += batch.shared().len();
            text.push(Line::default());
        }
        let count = |status: &str| totals.get(status).copied().unwrap_or(0);
        let mut summary = ["grabbed", "failed", "dropped", "sending", "pending"]
            .map(|status| format!("{} {status}", count(status)))
            .join(" · ");
        if count("omitted") > 0 {
            summary += &format!(" · {}", shared_target_omissions(count("omitted")));
        }
        text.extend(wrap_text(
            &Line::styled(format!("Total: {summary}"), MUTED),
            width,
        ));
        text
    }

    pub(super) fn sheet(&self, screen: Rect) -> Sheet {
        let title = Line::styled(
            format!("Session grab log — Enter or {BACK_KEYS} closes"),
            BOLD,
        );
        grab_spec(screen, title, Vec::new()).layout(screen, |w| self.body(w))
    }

    pub(super) fn scroll_mut(&mut self) -> &mut Scroll {
        &mut self.scroll
    }
}

// ── quit guard ───────────────────────────────────────────────────────

/// Asked when quitting while a batch runs.
pub struct QuitGuard {
    batch: Arc<GrabBatch>,
}

impl QuitGuard {
    pub(crate) fn new(batch: Arc<GrabBatch>) -> Self {
        Self { batch }
    }

    pub fn body(&self, inner: usize) -> Vec<Line<'static>> {
        let snap = self.batch.snapshot();
        let in_flight = usize::from(snap.in_flight.is_some());
        let queued = snap.queued();
        let dropped = match queued {
            0 => "nothing is queued".to_owned(),
            1 => "1 queued is dropped".to_owned(),
            n => format!("{n} queued are dropped"),
        };
        let mut body = vec![Line::default()];
        let status = format!(
            "{} of {} grabs sent · {in_flight} request in flight · {queued} queued",
            snap.sent(),
            self.batch.rows().len()
        );
        body.extend(wrap_text(&Line::raw(status), inner));
        for (key, label) in [
            (
                "Enter",
                "wait for the batch, then quit (default)".to_owned(),
            ),
            (
                "q",
                format!("quit now — the in-flight request finishes, {dropped}"),
            ),
            (BACK_KEYS, "keep working".to_owned()),
        ] {
            // Hang wrapped labels under the label, not the key.
            let key_width = BACK_KEYS.len() + 2;
            body.push(Line::default());
            body.extend(hanging_indent(
                &Line::styled(format!("{key:<key_width$}"), BOLD),
                &Line::raw(label),
                inner,
            ));
        }
        body
    }

    pub(super) fn sheet(&self, screen: Rect) -> Sheet {
        let spec = SheetSpec {
            width: dialog_width(usize::from(screen.width)),
            pad: (1, 1),
            gutter: false,
            title: vec![Line::styled("Quit? — grab in flight", BOLD)],
            body_cap: usize::MAX,
            footer: Vec::new(),
        };
        // The body is not a scroll area: it is cut, never scrolled.
        let inner = inner_width(screen.width);
        let mut sheet = spec.layout(screen, |_| self.body(inner));
        sheet.no_scrollbar();
        sheet
    }
}
