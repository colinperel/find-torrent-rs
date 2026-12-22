use super::*;
use crate::tui::{
    controls::{self, Action, Context, CursorMove},
    dialogs::ModalCx,
    lines::UpNextCue,
    links::{LinkNotice, copy_link, info_link},
    state::SearchRequest,
};
use crate::{formatting::terminal_text, models::Release, titles::query_season};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{
    layout::Position,
    style::{Color, Stylize},
};

/// Rows one wheel notch scrolls the results: Textual's default.
const WHEEL_ROWS: isize = 2;

/// Ctrl+G is Esc everywhere: an immediate Back on every terminal, where a
/// raw ESC waits for the next byte to tell it from a key sequence. Alt is
/// allowed, so a held ESC followed by Ctrl+G is a single Back.
fn back_chord_as_esc(event: Event) -> Event {
    match event {
        Event::Key(k)
            if k.code == KeyCode::Char('g')
                && k.modifiers.difference(KeyModifiers::ALT) == KeyModifiers::CONTROL =>
        {
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Esc,
                KeyModifiers::NONE,
                k.kind,
            ))
        }
        event => event,
    }
}

impl App {
    pub(super) fn link_availability(&self) -> (bool, bool) {
        self.results.current().map_or((false, false), |r| {
            (
                copy_link(&r.release, &self.settings.api_key).is_some(),
                info_link(&r.release, &self.settings.api_key).is_some(),
            )
        })
    }
    pub(super) fn context<'a>(
        &self,
        request: &'a SearchRequest,
        (can_copy, can_open): (bool, bool),
    ) -> Context<'a> {
        let row = self.results.current();
        Context {
            request,
            real_rows: !self.results.rows.is_empty(),
            has_marks: self.results.rows.has_marks(),
            releases: self.results.rows.outcome().is_some_and(|o| !o.is_empty()),
            packs_and_episodes: self.results.rows.has_packs_and_episodes,
            foreign_rows: self.results.rows.foreign_total > 0,
            suspect_rows: self.results.rows.suspect_total > 0,
            details_open: self.results.details && row.is_some(),
            can_copy,
            can_open,
            remote_session: self.links.ssh,
            searching: self.session.searching().is_some(),
            can_restore: self.session.failed().is_some_and(|f| f.previous.is_some()),
            retry_failed: self.session.failed().is_some() || self.jobs.probe_error.is_some(),
            grab_running: self.workflows.grabs().running(),
            has_grab_log: !self.workflows.grabs().reports().is_empty(),
            return_to_up_next: self.session.is_from_up_next(),
            // Only hides the hint: Ctrl+N still runs and says why it cannot open.
            up_next_available: self.up_next_cue() == UpNextCue::Offer,
            group_expanded: row.and_then(|r| (r.group_size > 1).then_some(r.expanded)),
        }
    }
    pub(super) fn modal_cx(&self) -> ModalCx {
        ModalCx {
            width: self.area.width,
            height: self.area.height,
        }
    }
    pub fn event(&mut self, event: Event) -> io::Result<()> {
        self.route(event, |links, page, release, key, clipboard| {
            links.dispatch(page, release, key, clipboard, &mut io::stdout().lock())
        })
    }
    /// Drive normal focus/eligibility/confirmation behavior while substituting
    /// only the OS opener and terminal clipboard transport (never a real browser in tests).
    pub fn event_with(
        &mut self,
        event: Event,
        out: &mut dyn Write,
        open: impl FnOnce(&str) -> bool,
    ) -> io::Result<()> {
        self.route(event, |links, page, release, key, clipboard| {
            links.activate(page, release, key, clipboard, out, open)
        })
    }
    fn route(
        &mut self,
        event: Event,
        dispatch: impl FnOnce(
            LinkSession,
            bool,
            &Release,
            &str,
            &mut String,
        ) -> io::Result<Option<LinkNotice>>,
    ) -> io::Result<()> {
        if self.exiting {
            return Ok(());
        }
        if let Event::Resize(width, height) = event {
            self.resize(Rect::new(0, 0, width, height));
            return Ok(());
        }
        if let Event::Mouse(pointer) = event {
            return self.pointer(pointer);
        }
        if matches!(&event, Event::Key(k) if k.kind==KeyEventKind::Release) {
            return Ok(());
        }
        let event = back_chord_as_esc(event);
        self.chrome_dirty = true;
        if self.workflows.is_open() {
            // A press in progress ends at a dialog.
            self.pressed = false;
            let cx = self.modal_cx();
            let effects = match event {
                Event::Key(k) if controls::is_quit_shortcut(&k) => self.workflows.quit_guarded(),
                Event::Key(k) => self
                    .workflows
                    .handle_key(k, &cx, self.controls.clipboard_mut()),
                Event::Paste(s) => {
                    self.workflows.paste(&s);
                    vec![]
                }
                _ => vec![],
            };
            self.effects(effects);
            return Ok(());
        }
        let req = self.session.request().clone();
        let ctx = self.context(&req, self.link_availability());
        let old_error = self.controls.numeric_error().map(str::to_owned);
        let browse = self.controls.browse_draft();
        let action = self
            .controls
            .dispatch(event, &ctx, &mut self.filters, &mut self.history);
        let opened_browse = !browse && self.controls.browse_draft();
        let error_changed = self.controls.numeric_error() != old_error.as_deref();
        if self.controls.browse_draft() != browse || error_changed {
            self.controls.reset_status_scroll();
        }
        // A new prompt or draft error supersedes prior validation. Merely
        // closing a draft must not dismiss a rejected submission.
        if (opened_browse || (error_changed && self.controls.numeric_error().is_some()))
            && self
                .status
                .as_ref()
                .is_some_and(|s| s.kind == StatusKind::Message)
        {
            self.status = None;
        }
        if matches!(action, Action::CopyLink | Action::OpenInfo) {
            let page = matches!(action, Action::OpenInfo);
            if let Some(row) = self.results.current()
                && let Some(notice) = dispatch(
                    self.links,
                    page,
                    &row.release,
                    &self.settings.api_key,
                    self.controls.clipboard_mut(),
                )?
            {
                self.notify(
                    notice.message(),
                    notice == LinkNotice::DownloadCopied,
                    if notice == LinkNotice::PageOpened {
                        3
                    } else {
                        5
                    },
                );
            }
        } else {
            self.action(action)?;
        }
        Ok(())
    }

    /// Pointer input on the results table as last drawn, where no dialog,
    /// dropdown or notice covers it. The wheel keeps the cursor visible
    /// without changing focus or dismissing an open dropdown. A
    /// left press focuses the table; its release on a row's cells moves the
    /// cursor there or, on the cursor's row, toggles the details. A press
    /// that closes a dropdown ends there: its release does nothing. The
    /// header and the right padding are the table's but no row's. A release
    /// counts only after a fresh press on the table, and nothing else acts:
    /// other buttons, motion, and a press or release anywhere else.
    fn pointer(&mut self, pointer: MouseEvent) -> io::Result<()> {
        let area = self.results_area;
        let at = Position::new(pointer.column, pointer.row);
        let dropdown = self.controls.dropdown().is_some();
        let covered = self.workflows.is_open()
            || dropdown && self.dropdown_area.contains(at)
            || self.notice_area.contains(at);
        let over = !covered && self.table_visible() && area.contains(at);
        match pointer.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.pressed = over && !dropdown;
                if over {
                    self.chrome_dirty = true;
                    self.controls.focus_results(true);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let pressed = std::mem::take(&mut self.pressed);
                let cells = pressed && over && at.x + 1 < area.right();
                // Body rows start below the header.
                let index = usize::from(at.y.saturating_sub(area.y))
                    .checked_sub(1)
                    .map(|row| self.results.top() + row)
                    .filter(|&index| cells && index < self.results.rows.len());
                if let Some(index) = index {
                    self.chrome_dirty = true;
                    self.action(if index == self.results.cursor {
                        Action::ToggleDetails
                    } else {
                        Action::MoveCursor(CursorMove::Relative(
                            index as isize - self.results.cursor as isize,
                        ))
                    })?;
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp
                if over
                    && !pointer
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) =>
            {
                let rows = if pointer.kind == MouseEventKind::ScrollUp {
                    -WHEEL_ROWS
                } else {
                    WHEEL_ROWS
                };
                // An outstanding press no longer identifies the same row.
                self.pressed = false;
                if self.results.wheel(rows) {
                    self.controls.reset_details_scroll();
                    self.chrome_dirty = true;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn resize(&mut self, area: Rect) {
        // Width changes invalidate fitted text. The viewport (including
        // height-only resizes) is measured and settled on every draw.
        if self.area != area {
            let width_changed = self.area.width != area.width;
            self.chrome_dirty |= width_changed;
            self.results.resize(width_changed);
            self.area = area;
        }
    }
    fn action(&mut self, action: Action) -> io::Result<()> {
        match action {
            Action::Noop | Action::CopyLink | Action::OpenInfo => {}
            Action::Search(req) => {
                self.start(req);
                self.controls.focus_results(true);
            }
            Action::NetworkError(message) => self.set_status(
                Line::from(terminal_text(&message)).fg(Color::Yellow),
                StatusKind::Message,
            ),
            Action::FiltersChanged | Action::ResetFilters | Action::ToggleSeason => {
                self.derive(false);
                if matches!(action, Action::ResetFilters) {
                    self.notify("filters reset", false, 3);
                }
                if matches!(action, Action::ToggleSeason) {
                    let message = match query_season(&self.session.request().query) {
                        None => "this query names no single season to filter on".to_owned(),
                        Some(s) if self.filters.live().season_only => {
                            format!("season {s} only — t shows every season")
                        }
                        _ => "showing every season — t filters to the query's season".to_owned(),
                    };
                    self.notify(message, false, 3);
                }
            }
            Action::ProtocolSortChanged { protocol, sort } => {
                self.derive(false);
                self.notify(
                    format!("sort → {sort} (protocol {protocol}) · s to change"),
                    false,
                    4,
                );
            }
            Action::Retry => {
                if self.session.searching().is_none() {
                    let req = self.session.request();
                    if req.browse || !req.query.is_empty() {
                        self.start(req.clone());
                    } else {
                        self.jobs.indexers = None;
                        self.probe();
                    }
                }
            }
            Action::CancelSearch => {
                self.session.cancel();
                self.restored();
                self.notify(
                    if self.session.on_splash() {
                        "search cancelled"
                    } else {
                        "search cancelled — previous results restored"
                    },
                    false,
                    3,
                );
            }
            Action::RestoreResults => {
                self.session.dismiss_failure();
                self.restored();
            }
            Action::MoveCursor(m) => {
                if self.results.move_cursor(m) {
                    self.controls.reset_details_scroll();
                }
            }
            Action::ToggleGroup => self.results.toggle_group(),
            Action::TogglePick => {
                if let Some(position) = self.results.toggle_pick() {
                    self.not_grabbable(position);
                } else {
                    self.controls.reset_details_scroll();
                }
            }
            Action::SelectAll => {
                let skipped = self.results.select_all();
                if skipped != 0 {
                    self.notify(format!("{skipped} not grabbable skipped"), true, 4);
                }
            }
            Action::ClearPicks => {
                self.results.clear_picks();
                self.notify("picks cleared", false, 2);
            }
            Action::BumpShow(delta) => {
                if let Some(ceiling) = self.results.rows.bump_show(delta) {
                    self.derive(false);
                    let shown = self.results.rows.len();
                    self.notify(
                        format!(
                            "showing {shown} row{} (+/- adjusts, up to {ceiling})",
                            if shown == 1 { "" } else { "s" }
                        ),
                        false,
                        3,
                    );
                }
            }
            Action::Grab => self.grab(),
            Action::GrabLog => {
                let e = self.workflows.show_log();
                self.effects(e);
            }
            Action::ToggleDetails => {
                self.results.details = !self.results.details;
                self.controls.reset_details_scroll();
            }
            Action::RescanLibrary => {
                if self.settings.movies_dir.is_none() && self.settings.tv_dir.is_none() {
                    self.notify("library check is not configured", false, 3);
                } else {
                    self.jobs
                        .scan(self.settings.library_roots(), self.post_background.clone())?;
                    self.notify("rescanning libraries…", false, 3);
                }
            }
            Action::Help => self.workflows.open_help(),
            Action::HistorySearch(initial) => {
                let e = self
                    .workflows
                    .open_history(self.history.entries(), &initial);
                self.effects(e);
            }
            Action::UpNext => {
                let e = self.workflows.open_up_next(
                    self.results.rows.library.as_ref(),
                    self.jobs.rescanning,
                    self.results.rows.clock_today(),
                    self.session.request().indexer.as_deref(),
                );
                self.effects(e);
            }
            Action::Quit => {
                let e = self.workflows.quit_guarded();
                self.effects(e);
            }
        }
        Ok(())
    }
    fn not_grabbable(&mut self, position: usize) {
        self.notify(
            format!("row {position} cannot be grabbed — indexer returned no GUID/indexerId"),
            true,
            4,
        );
    }
    fn grab(&mut self) {
        if self.workflows.grabs().running() {
            self.workflows.show_progress();
            return;
        }
        let mut picks = self.results.rows.picked();
        if picks.is_empty() {
            if self.results.rows.has_marks() {
                self.notify(
                    "picked listings unavailable — change filters or press A to clear picks",
                    true,
                    4,
                );
                return;
            }
            let Some(row) = self.results.current() else {
                return;
            };
            if !row.release.can_grab() {
                self.not_grabbable(row.position);
                return;
            }
            picks.push(row);
        }
        let snapshot: Vec<_> = picks.into_iter().cloned().collect();
        self.workflows
            .confirm_grab(&snapshot, &|r| self.results.rows.library_match(r));
        self.refresh_review();
    }
    pub(super) fn submit_history(&mut self, query: String) {
        match self
            .controls
            .submit_history(&query, self.filters.live(), &mut self.history)
        {
            Action::Search(req) => {
                self.start(req);
                self.controls.focus_results(true);
            }
            Action::NetworkError(msg) => self.set_status(
                Line::from(terminal_text(&msg)).fg(Color::Yellow),
                StatusKind::Message,
            ),
            _ => {}
        }
    }
}
