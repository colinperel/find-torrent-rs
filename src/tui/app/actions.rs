use super::*;
use crate::tui::{
    controls::{self, Action, Context, CursorMove},
    dialogs::ModalCx,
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
const WHEEL_ROWS: usize = 2;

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
        self.rows
            .row(self.cursor)
            .filter(|_| self.details)
            .map_or((false, false), |r| {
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
        let row = self.rows.row(self.cursor);
        Context {
            request,
            real_rows: !self.rows.is_empty(),
            releases: self.rows.outcome().is_some_and(|o| !o.is_empty()),
            packs_and_episodes: self.rows.has_packs_and_episodes,
            foreign_rows: self.rows.foreign_total > 0,
            suspect_rows: self.rows.suspect_total > 0,
            details_open: self.details && row.is_some(),
            can_copy,
            can_open,
            remote_session: self.links.ssh,
            searching: self.session.searching().is_some(),
            can_restore: self.session.failed().is_some_and(|f| f.previous.is_some()),
            retry_failed: self.session.failed().is_some() || self.jobs.probe_error.is_some(),
            grab_running: self.workflows.grabs().running(),
            has_grab_log: !self.workflows.grabs().reports().is_empty(),
            group_expanded: row.and_then(|r| r.group.as_ref().map(|_| r.expanded)),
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
        if self.controls.browse_draft() != browse {
            if self.controls.browse_draft() {
                self.set_status(controls::BROWSE_PROMPT, StatusKind::BrowsePrompt);
            } else {
                self.clear_status(StatusKind::BrowsePrompt);
            }
        }
        let new_error = self.controls.numeric_error();
        if new_error != old_error.as_deref() {
            if let Some(reason) = new_error {
                self.set_status(
                    Line::from(terminal_text(reason)).fg(Color::Yellow),
                    StatusKind::NumericError,
                );
            } else {
                self.clear_status(StatusKind::NumericError);
            }
        }
        if matches!(action, Action::CopyLink | Action::OpenInfo) {
            let page = matches!(action, Action::OpenInfo);
            if let Some(row) = self.rows.row(self.cursor).filter(|_| self.details)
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
    /// dropdown or notice covers it, as the oracle's table takes it. The
    /// wheel scrolls the viewport alone, an open dropdown staying open. A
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
                    .map(|row| self.top + row)
                    .filter(|&index| cells && index < self.rows.len());
                if let Some(index) = index {
                    self.chrome_dirty = true;
                    self.action(if index == self.cursor {
                        Action::ToggleDetails
                    } else {
                        Action::MoveCursor(CursorMove::Relative(
                            index as isize - self.cursor as isize,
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
                let top = if pointer.kind == MouseEventKind::ScrollUp {
                    self.top.saturating_sub(WHEEL_ROWS)
                } else {
                    let last = self.rows.len().saturating_sub(self.body_rows.max(1));
                    (self.top + WHEEL_ROWS).min(last).max(self.top)
                };
                if top != self.top {
                    self.top = top;
                    self.detached = true;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn resize(&mut self, area: Rect) {
        if self.area != area {
            self.area = area;
            self.derive(self.session.searching().is_some());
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
                let last = self.rows.len().saturating_sub(1);
                let target = match m {
                    CursorMove::First => 0,
                    CursorMove::Last => last,
                    CursorMove::Relative(n) | CursorMove::Page(n) => {
                        self.cursor.saturating_add_signed(n).min(last)
                    }
                };
                // A page first shows the row it leaves, as the oracle's
                // move_cursor does; any other move the cursor cannot make
                // leaves a scrolled viewport alone.
                if matches!(m, CursorMove::Page(_)) {
                    self.show_cursor_row(self.body_rows);
                    self.reanchor();
                } else if self.cursor != target {
                    self.reanchor();
                }
                if self.cursor != target {
                    self.cursor = target;
                    self.controls.reset_details_scroll();
                }
            }
            Action::ToggleGroup => {
                let anchor = self.rows.anchor(self.cursor);
                if self.rows.toggle_group(self.cursor) {
                    self.cursor = self.rows.anchor_index(anchor.as_ref());
                    self.table = None;
                    self.reanchor();
                    self.sync_browse_cue();
                }
            }
            Action::TogglePick => {
                if let Some(row) = self.rows.row(self.cursor) {
                    if !row.release.can_grab() {
                        self.not_grabbable(row.position);
                    } else {
                        self.rows.set_selected(self.cursor, !row.selected);
                        let next = (self.cursor + 1).min(self.rows.len().saturating_sub(1));
                        // The row is repainted in place; only the cursor's
                        // step scrolls, first to the row it leaves, as the
                        // oracle's move_cursor does.
                        if next != self.cursor {
                            self.show_cursor_row(self.body_rows);
                            self.cursor = next;
                            self.reanchor();
                        }
                        self.table = None;
                        self.controls.reset_details_scroll();
                    }
                }
            }
            Action::SelectAll => {
                let skipped = self.rows.select_all();
                self.table = None;
                if skipped != 0 {
                    self.notify(format!("{skipped} not grabbable skipped"), true, 4);
                }
            }
            Action::ClearPicks => {
                self.rows.clear_marks();
                self.table = None;
                self.reanchor();
                self.notify("selection cleared", false, 2);
            }
            Action::BumpShow(delta) => {
                if let Some(ceiling) = self.rows.bump_show(delta) {
                    self.derive(false);
                    let shown = self.rows.len();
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
                self.details = !self.details;
                self.controls.reset_details_scroll();
            }
            Action::RescanLibrary => {
                if self.settings.movies_dir.is_none() && self.settings.tv_dir.is_none() {
                    self.notify("library check is not configured", false, 3);
                } else {
                    self.jobs
                        .scan(&self.settings, self.post_background.clone())?;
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
                    self.rows.library.as_ref(),
                    self.jobs.rescanning,
                    self.rows.clock_today(),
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
        let mut picks = self.rows.picked();
        if picks.is_empty() {
            if self.rows.has_marks() {
                self.notify(
                    "picked listings unavailable — change filters or press A to clear picks",
                    true,
                    4,
                );
                return;
            }
            let Some(row) = self.rows.row(self.cursor) else {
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
            .confirm_grab(&snapshot, &|r| self.rows.library_match(r));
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
