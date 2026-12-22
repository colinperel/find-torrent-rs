use super::*;
use crate::{
    models::ProtocolFilter,
    tui::{
        controls::Viewport,
        dialogs::Modal,
        footer::{Action as HintAction, BACK_KEYS, Hint},
        layout::{self, Body, View},
        lines,
        presentation::{ACCENT, SPINNER_FRAMES, TuiWidth, WARNING, wrap_text},
        state::{SearchPhase, listing_key},
        table_view::{GroupBadge, TableRow, TableView},
    },
};
use ratatui::{
    Frame, Terminal,
    backend::Backend,
    style::Color,
    text::Span,
    widgets::{Block, Borders, Clear, Paragraph},
};
use time::UtcDateTime;

/// A spinner changes the progress line, not the release descriptions, link eligibility or picks.
pub(super) struct Chrome {
    pane: Vec<Line<'static>>,
    details: Vec<Line<'static>>,
    summary: Line<'static>,
    feedback: Option<Line<'static>>,
    chips: Line<'static>,
    heading: Option<String>,
    up_next_ready: Option<usize>,
    show_status: Line<'static>,
    picks: Picks,
    group_label: Option<String>,
    copy: bool,
    open: bool,
}

struct Picks {
    count: usize,
    review: String,
    can_select_all: bool,
    line: Line<'static>,
    outside_batch: usize,
}

struct Bottom {
    selection: Line<'static>,
    status: Vec<Line<'static>>,
    tall: bool,
}
fn append(to: &mut Line<'static>, line: Line<'static>) {
    let style = line.style;
    to.spans.extend(line.spans.into_iter().map(|mut s| {
        s.style = style.patch(s.style);
        s
    }));
}

impl App {
    fn width(&self) -> usize {
        usize::from(self.area.width)
    }
    fn comfortable(&self) -> bool {
        self.width() >= TuiWidth::COMFORTABLE
    }
    pub(super) fn table_visible(&self) -> bool {
        self.session.searching().is_some() || !self.results.rows.is_empty()
    }
    fn chips(&self) -> Line<'static> {
        if self.session.on_splash() {
            return Line::default();
        }
        lines::filters_line(
            self.filters.live(),
            self.session.request(),
            (!self.workflows.is_open()).then_some(&self.controls),
            self.width(),
        )
    }
    fn summary(&self) -> Line<'static> {
        if self.session.failed().is_some() {
            return Line::styled(
                "search failed — nothing shown",
                super::super::presentation::ERROR,
            );
        }
        if let Some(s) = self
            .session
            .searching()
            .filter(|_| self.results.rows.is_empty())
        {
            return lines::waiting_summary(s, self.comfortable());
        }
        let Some(p) = self.results.rows.prepared() else {
            return Line::default();
        };
        lines::summary_line(
            self.width(),
            lines::Summary {
                visible: self.results.rows.len(),
                received: p.received_count,
                folded: self.results.rows.folded_count(),
                packs: self.results.rows.folded_packs(),
                in_library: self.results.rows.in_library_count(),
                suspects: self.results.rows.suspect_shown_count(),
                reasons: &self.results.rows.hidden_reasons,
                airdates_failed: self
                    .results
                    .rows
                    .outcome()
                    .is_some_and(|o| o.status.schedule.failure().is_some()),
            },
        )
    }
    fn picks(&self) -> Picks {
        let picks = self.results.rows.picked();
        let releases: Vec<_> = picks.iter().map(|r| r.release.as_ref()).collect();
        let flagged = releases
            .iter()
            .filter(|r| self.results.rows.library_match(r).is_some())
            .count();
        let outside_batch = if let Some(batch) = self
            .workflows
            .grabs()
            .batch()
            .filter(|_| self.workflows.grabs().running() && !picks.is_empty())
        {
            let in_batch: std::collections::HashSet<_> = batch
                .picks()
                .iter()
                .filter_map(|r| listing_key(&r.release))
                .collect();
            picks
                .iter()
                .filter(|r| listing_key(&r.release).is_some_and(|k| !in_batch.contains(&k)))
                .count()
        } else {
            0
        };
        Picks {
            count: picks.len(),
            review: match picks.len() {
                0 if !self.comfortable()
                    && (self.results.details || self.controls.filter_bar_open()) =>
                {
                    "review".into()
                }
                0 => "review row".into(),
                n if !self.comfortable() => format!("review {n}"),
                1 => "review 1 pick".into(),
                n => format!("review {n} picks"),
            },
            can_select_all: self
                .results
                .rows
                .rows()
                .any(|r| !r.selected && r.release.can_grab()),
            line: lines::selection_text(&releases, flagged),
            outside_batch,
        }
    }
    /// Persistent conditions come from the controls and the displayed
    /// outcome. A toast or the last action's reply cannot clear them.
    fn feedback(&self, picks: &Picks) -> Option<Line<'static>> {
        // A rejected submission explains what to fix in the active draft.
        if let Some(status) = &self.status
            && status.kind == StatusKind::Message
        {
            return Some(status.line.clone());
        }
        if let Some(reason) = self.controls.numeric_error() {
            return Some(Line::styled(
                crate::formatting::terminal_text(reason),
                Color::Yellow,
            ));
        }
        if self.controls.browse_draft() {
            return Some(Line::from(super::super::controls::BROWSE_PROMPT));
        }
        if let Some(status) = &self.status {
            return Some(status.line.clone());
        }
        if picks.count == 0 && self.results.rows.has_marks() {
            return Some(Line::styled(
                if matches!(
                    self.controls.focus(),
                    layout::Focus::Results | layout::Focus::Pane
                ) {
                    "All picks hidden — change filters or press A to clear picks"
                } else {
                    "All picks hidden — change filters or return to results"
                },
                WARNING,
            ));
        }
        if picks.count == 0
            && self.session.request().browse
            && matches!(self.session.state(), SessionState::Loaded(_))
            && !self.filters.live().hide_in_library
        {
            let count = self.results.rows.in_library_count();
            if count > 0 {
                return Some(Line::styled(
                    format!("{count} owned — l hides them"),
                    WARNING,
                ));
            }
        }
        None
    }
    fn bottom(&self, chrome: &Chrome) -> Bottom {
        let picks = &chrome.picks;
        let search = self.session.searching();
        let running = self.workflows.grabs().running();
        let warning = self.results.rows.outcome().and_then(lines::search_warnings);
        let news = running || search.is_some() || chrome.feedback.is_some();
        let mut selection = Line::default();
        let mut status = Line::default();
        let library = if self.session.on_splash() {
            None
        } else {
            lines::library_status(
                self.results.rows.library.as_deref(),
                &self.results.rows.library_warnings,
                self.jobs.rescanning,
                self.settings.media_dir.as_deref(),
                self.comfortable(),
            )
        };
        let separate = !news
            && warning.is_none()
            && !self.jobs.rescanning
            && self.results.rows.library_warnings.is_empty()
            && picks.count > 0;
        if separate {
            selection = picks.line.clone();
        } else if let Some(batch) = self.workflows.grabs().batch().filter(|_| running) {
            status = Line::from(vec![
                Span::styled(format!("{} ", SPINNER_FRAMES[self.frame]), ACCENT),
                Span::raw(format!(
                    "grabbing — {} of {} sent",
                    batch.sent(),
                    batch.rows().len()
                )),
            ]);
            if picks.outside_batch > 0 {
                append(&mut status, lines::picks_suffix(picks.outside_batch, true));
            }
        } else if let Some(s) = search {
            status = lines::search_progress(
                s,
                self.frame,
                Instant::now().saturating_duration_since(s.phase_started),
                self.comfortable(),
            );
            if !self.workflows.is_open()
                && matches!(
                    self.controls.focus(),
                    layout::Focus::Results | layout::Focus::Pane
                )
            {
                status.push_span(format!(" · {BACK_KEYS} cancels"));
            }
        } else if let Some(line) = &chrome.feedback {
            status = line.clone();
            if picks.count > 0 {
                append(&mut status, lines::picks_suffix(picks.count, false));
            }
        } else if picks.count > 0 {
            status = picks.line.clone();
        }
        for line in [warning, library.filter(|_| !running && !separate)]
            .into_iter()
            .flatten()
        {
            if status.width() != 0 {
                status.push_span("\n");
            }
            append(&mut status, line);
        }
        if (!self.session.on_splash() || status.width() > 0)
            && let Some(w) = lines::narrow_warning(self.width())
        {
            if status.width() != 0 {
                status.push_span("\n");
            }
            append(&mut status, w);
        }
        let tall = lines::status_is_tall(
            &status,
            self.width(),
            !running && search.is_some() && self.results.rows.library.is_none(),
        );
        let status = if status.width() == 0 {
            vec![]
        } else {
            wrap_text(&status, self.width().saturating_sub(2).max(1))
        };
        Bottom {
            selection,
            status,
            tall,
        }
    }
    fn prepare_table(&mut self) {
        if !self.table_visible() || self.results.table.is_some() {
            return;
        }
        let rows: Vec<_> = self
            .results
            .rows
            .rows()
            .map(|row| TableRow {
                release: &row.release,
                analysis: &row.analysis,
                position: row.position,
                picked: row.selected,
                grabbed: row
                    .release
                    .content_key()
                    .is_some_and(|k| self.workflows.grabs().grabbed_keys().contains(&k)),
                suspect: row.suspect.is_some(),
                in_library: self.results.rows.library_match(&row.release).is_some(),
                group: GroupBadge::from(row),
            })
            .collect();
        let s = self.session.searching();
        let t = TableView {
            rows: &rows,
            now: UtcDateTime::now(),
            show_protocol: self.filters.live().effective.protocol_filter == ProtocolFilter::Any,
            show_library: self.results.rows.library.is_none()
                || self.results.rows.library_check_active(),
            library_pending: self.results.rows.library.is_none(),
            settled: s.is_none(),
            skeleton: s.is_some_and(|s| s.phase == SearchPhase::Searching),
            sort_order: (!self.filters.live().season_sort)
                .then_some(self.filters.live().effective.sort_order),
        };
        self.results.table = Some(t.prepare(self.width()));
    }
    /// Up Next is set up with TVmaze on and a TV library, and opens once
    /// that library is scanned and has series folders.
    pub(super) fn up_next_cue(&self) -> lines::UpNextCue {
        let library = self.results.rows.library.as_ref();
        let episodes = library.and_then(|l| l.episodes());
        if self.settings.tvmaze_url.is_none() {
            lines::UpNextCue::Off("TVmaze is disabled")
        } else if self.settings.tv_dir.is_none() && episodes.is_none() {
            lines::UpNextCue::Off("no TV library configured")
        } else if library.is_none() || self.jobs.rescanning {
            lines::UpNextCue::AfterScan
        } else if episodes.is_none() {
            lines::UpNextCue::Off("TV library is not readable")
        } else if episodes.is_some_and(|e| e.series().is_empty()) {
            lines::UpNextCue::Off("TV library has no series folders")
        } else {
            lines::UpNextCue::Offer
        }
    }
    fn chrome(&self) -> Chrome {
        let req = self.session.request();
        let f = self.filters.live();
        let width = self.width().saturating_sub(2).max(1);
        let pane = match self.session.state() {
            SessionState::Idle(_) => lines::splash_text(&lines::Splash {
                focus: self.controls.focus(),
                probe_error: self.jobs.probe_error.as_deref(),
                indexer_count: self.jobs.indexers,
                library: self.results.rows.library.as_deref(),
                up_next: self.up_next_cue(),
                // A dialog over the splash (the filtered history picker
                // above all) must not show unrelated queries behind it.
                recent: if self.settings.history && !self.workflows.is_open() {
                    self.history.entries()
                } else {
                    &[]
                },
                width,
            }),
            SessionState::Failed(f) => lines::error_text(&f.error, f.previous.is_some()),
            SessionState::Loaded(_) if self.results.rows.is_empty() => {
                lines::zero_results_text(req, &self.results.rows, f, self.controls.focus())
            }
            _ => vec![],
        };
        let pane: Vec<_> = pane
            .into_iter()
            .flat_map(|line| {
                if line.width() <= width {
                    vec![line]
                } else {
                    wrap_text(&line, width)
                }
            })
            .collect();
        let details = self
            .results
            .current()
            .filter(|_| self.results.details)
            .map(|r| {
                lines::details_text(
                    &r.release,
                    self.results.rows.library_match(&r.release).as_deref(),
                    r.suspect.as_ref(),
                    self.width(),
                    UtcDateTime::now(),
                )
            })
            .unwrap_or_default();

        let (copy, open) = self.link_availability();
        let show_status = if self.results.rows.library_hidden_dominant()
            && !self.session.on_splash()
            && self.session.failed().is_none()
        {
            let hidden = self.results.rows.library_hidden;
            let overhead = lines::owned_show_banner_overhead(hidden);
            let status_room = width.saturating_sub(overhead);
            if status_room >= 8
                && let Some(status) = self.results.rows.show_status(status_room)
            {
                lines::owned_show_banner(width, &status, hidden)
            } else {
                lines::owned_banner(
                    width,
                    self.results.rows.library_hidden_title.as_deref(),
                    hidden,
                )
            }
        } else {
            self.results
                .rows
                .show_status(width)
                .map_or_else(Line::default, |status| Line::raw(status.to_string()))
        };
        let up_next_ready = self.workflows.up_next_ready_count(
            self.results.rows.library.as_ref(),
            self.results.rows.clock_today(),
            self.session.request().indexer.as_deref(),
        );
        let heading = (!self.session.on_splash())
            .then(|| lines::results_heading(req, self.session.matched_indexers(), self.width()));
        let picks = self.picks();
        Chrome {
            pane,
            details,
            heading,
            up_next_ready,
            chips: self.chips(),
            show_status,
            summary: self.summary(),
            feedback: self.feedback(&picks),
            picks,
            group_label: self
                .results
                .current()
                .filter(|r| self.comfortable() && r.group_size > 1)
                .map(|r| {
                    let verb = if r.expanded { "collapse" } else { "expand" };
                    if let Some(key) = &r.season {
                        format!("{verb} {} S{:02} packs", r.group_size, key.season)
                    } else {
                        format!("{verb} {} versions", r.group_size)
                    }
                }),
            copy,
            open,
        }
    }
    fn footer_hints<'a>(&self, chrome: &'a Chrome) -> Vec<Hint<'a>> {
        if self.workflows.is_open() {
            return vec![Hint {
                action: HintAction::Back,
                key: BACK_KEYS,
                label: "back",
            }];
        }
        let cx = self.context(self.session.request(), (chrome.copy, chrome.open));
        let mut hints: Vec<Hint<'a>> = self.controls.hints(&cx, &self.filters);
        // These keys still dispatch to explain unavailable actions. Advertise
        // only what the current session, picks and cursor can actually do.
        let row = self.results.current();
        let pickable = row.is_some_and(|r| r.release.can_grab());
        hints.retain_mut(|hint| match hint.action {
            HintAction::History | HintAction::OpenHistorySearch => {
                !self.history.entries().is_empty()
            }
            HintAction::ToggleSelect => {
                if row.is_some_and(|r| r.selected) {
                    hint.label = "unpick";
                }
                pickable
            }
            HintAction::ClearSelection => cx.has_marks,
            HintAction::SelectAll => chrome.picks.can_select_all,
            // In compact grouped results the query row already advertises /.
            HintAction::FocusQuery
                if !self.comfortable()
                    && cx.group_expanded.is_some()
                    && self.controls.focus() == layout::Focus::Results =>
            {
                false
            }
            HintAction::ToggleGroup => {
                if let Some(label) = &chrome.group_label {
                    hint.label = label;
                }
                true
            }
            HintAction::Grab => {
                if !cx.grab_running {
                    hint.label = &chrome.picks.review;
                }
                cx.grab_running
                    || chrome.picks.count > 0
                    || (pickable && !self.results.rows.has_marks())
            }
            _ => true,
        });
        hints
    }
    fn with_view<R>(
        &self,
        chrome: &Chrome,
        bottom: &Bottom,
        header: Line<'static>,
        use_view: impl FnOnce(&View<'_>) -> R,
    ) -> R {
        let req = self.session.request();
        let body = match self.results.table.as_ref().filter(|_| self.table_visible()) {
            Some(table) => Body::Table {
                table,
                cursor: (!self.results.rows.is_empty()).then_some(self.results.cursor),
                offset: self.results.top(),
            },
            None => Body::Pane(&chrome.pane),
        };
        let covered = self.workflows.is_open();
        let hints = self.footer_hints(chrome);
        let fields = self
            .controls
            .filter_bar_open()
            .then(|| self.controls.control_fields(self.filters.live(), req));
        let view = View {
            splash: self.session.on_splash(),
            query: self.controls.query(),
            controls: fields.as_ref(),
            dropdown: self.controls.dropdown(),
            covered,
            focus: self.controls.focus(),
            body,
            header,
            chips: chrome.chips.clone(),
            show_status: chrome.show_status.clone(),
            summary: chrome.summary.clone(),
            selection: bottom.selection.clone(),
            status: &bottom.status,
            details: &chrome.details,
            hints: &hints,
            status_offset: self.controls.status_offset(),
            details_offset: self.controls.details_offset(),
            status_tall: bottom.tall,
            no_color: self.no_color,
        };
        use_view(&view)
    }
    /// Enable confirmation only after the backend has flushed its frame.
    pub fn paint<B: Backend>(&mut self, terminal: &mut Terminal<B>) -> Result<(), B::Error> {
        terminal.draw(|frame| self.draw(frame))?;
        self.workflows.painted();
        Ok(())
    }

    /// Render into a buffer. Call `workflows.painted()` only after a flush
    /// and, on a Unix terminal, after separating out pre-flush input.
    pub(super) fn draw(&mut self, frame: &mut Frame<'_>) {
        self.resize(frame.area());
        self.prepare_table();
        let chrome = match self.chrome.take() {
            Some(previous) if !self.chrome_dirty => previous,
            previous => {
                let chrome = self.chrome();
                if previous
                    .as_ref()
                    .is_some_and(|prev| prev.details != chrome.details)
                {
                    self.controls.reset_details_scroll();
                }
                chrome
            }
        };
        self.chrome_dirty = false;
        let bottom = self.bottom(&chrome);
        // The header occupies one row regardless of its text. Fit the range
        // only after measuring and settling this frame's actual body.
        let plan = self.with_view(&chrome, &bottom, Line::default(), |v| {
            v.measure(frame.area())
        });
        let visible = self.results.frame(plan.table_body_rows);
        // Short terminals can lose the entire chip line. Keep the active
        // order visible even if its column (e.g. Quality) is also hidden.
        let compact_heading = chrome
            .heading
            .as_ref()
            .filter(|_| plan.chips.is_empty())
            .map(|scope| {
                format!(
                    "{scope} · sort {}",
                    lines::sort_label(self.filters.live(), self.session.request())
                )
            });
        let header = lines::header_line(
            self.width(),
            self.session.on_splash(),
            compact_heading.as_deref().or(chrome.heading.as_deref()),
            self.jobs.probe_error.as_deref(),
            self.jobs.indexers,
            self.results.rows.library.as_deref(),
            self.jobs.rescanning,
            lines::row_position(self.results.cursor, self.results.rows.len(), visible),
            chrome.up_next_ready,
        );
        self.controls.update_viewport(Viewport {
            table: self.table_visible(),
            table_rows: plan.table_body_rows,
            dropdown_rows: plan.dropdown_rows,
            details_rows: usize::from(plan.details.height.saturating_sub(1)),
            details_max_scroll: plan.details_max_scroll,
            status_rows: usize::from(plan.status.height.saturating_sub(1)),
            status_max_scroll: plan.status_max_scroll,
        });
        let (results, dropdown) = self.with_view(&chrome, &bottom, header, |v| {
            let plan = layout::render(frame, v);
            let table = matches!(v.body, Body::Table { .. });
            (
                if table { plan.body } else { Rect::default() },
                plan.dropdown,
            )
        });
        self.results_area = results;
        self.dropdown_area = dropdown;
        self.chrome = Some(chrome);
        self.notice_area = Rect::default();
        // A stale cancellation contradicts a new review. Other dialogs can
        // leave room for fresh feedback (e.g. picks cleared under progress).
        if let Some(notice) = &self.notice
            && !matches!(self.workflows.modals().top(), Some(Modal::ConfirmGrab(_)))
        {
            let area = frame.area();
            let width = area.width.saturating_sub(2).min(52);
            let lines = wrap_text(
                &Line::from(notice.text.as_str()),
                usize::from(width.saturating_sub(2)).max(1),
            );
            let height = area
                .height
                .saturating_sub(3)
                .min(u16::try_from(lines.len() + 2).unwrap_or(u16::MAX));
            if width >= 4 && height >= 3 {
                let rect = Rect::new(
                    area.right() - width,
                    area.bottom() - 1 - height,
                    width,
                    height,
                );
                frame.render_widget(Clear, rect);
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_style(if notice.warning { WARNING } else { ACCENT });
                frame.render_widget(Paragraph::new(lines).block(block), rect);
                self.notice_area = rect;
            }
        }
        if self.workflows.is_open() {
            let cx = self.modal_cx();
            self.workflows.render(frame, &cx);
        }
        if self.no_color {
            for cell in &mut frame.buffer_mut().content {
                cell.fg = Color::Reset;
                cell.bg = Color::Reset;
                cell.underline_color = Color::Reset;
            }
        }
    }
}
