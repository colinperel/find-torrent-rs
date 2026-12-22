//! Text for main-screen chrome, status and message panes.

use super::{
    controls::{Controls, Local, resolution_label},
    presentation::{
        ACCENT, BOLD, ERROR, LIB_GLYPH, MUTED, NOT_GRABBABLE_GLYPH, SELECTED_GLYPH, SPINNER_FRAMES,
        SUCCESS, TuiWidth, WARNING, ellipsize_line, hanging_indent, line_width, release_meta,
        release_quality, suspect_warning, wrap_text,
    },
    rows::RowModel,
    search::INDEXER_RESOLVE_TIMEOUT,
    state::{
        PROTOCOL_CYCLE, SearchOutcome, SearchPhase, SearchRequest, Searching, TuiFilters,
        cycle_next,
    },
};
use crate::{
    client::REQUEST_TIMEOUT,
    formatting::{
        cell_len, ellipsize, grouped, human_age, human_size, library_counts, terminal_text,
    },
    library::LibraryScan,
    models::{IndexerRef, ProtocolFilter, Release, category_name, invalid_rows_note},
    results::{ExclusionReason, Suspicion},
    titles::{Kind, KindFilter, kind_marker, language_evidence, query_season, release_kind},
};
use ratatui::{
    style::Color,
    text::{Line, Span},
};
use std::{ops::Range, path::Path, time::Duration};
use time::UtcDateTime;

const APP_NAME: &str = "trova";

pub(super) fn row_position(cursor: usize, total: usize, visible: Range<usize>) -> Option<String> {
    (!visible.is_empty()).then(|| {
        format!(
            "row {}/{} · view {}–{}",
            grouped(cursor + 1),
            grouped(total),
            grouped(visible.start + 1),
            grouped(visible.end),
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn header_line(
    width: usize,
    splash: bool,
    results_heading: Option<&str>,
    probe_error: Option<&str>,
    indexer_count: Option<usize>,
    library: Option<&LibraryScan>,
    rescanning: bool,
    row_position: Option<String>,
    up_next_ready: Option<usize>,
) -> Line<'static> {
    // The splash already has the wordmark beside the logo.
    let mut header = if splash {
        Line::default()
    } else {
        Line::from(Span::styled(APP_NAME, BOLD))
    };
    let mut context = Line::default();
    if !splash && let Some(heading) = results_heading {
        if let Some(position) = row_position {
            context.push_span(Span::styled(position, MUTED));
        }
        // Leave both gutters and a gap. Drop the app name before cutting
        // into the search scope to fit the position.
        let heading = terminal_text(heading);
        let room = width.saturating_sub(line_width(&context) + 3);
        let prefix = APP_NAME.len() + 3;
        let heading_room = if !context.spans.is_empty() && prefix + cell_len(&heading) > room {
            header = Line::default();
            room
        } else {
            room.saturating_sub(prefix)
        };
        if heading_room > 0 {
            if !header.spans.is_empty() {
                header.push_span(Span::styled(" · ", MUTED));
            }
            header.push_span(Span::styled(
                ellipsize(&heading, heading_room),
                ACCENT.patch(BOLD),
            ));
        }
    }
    let room = width.saturating_sub(line_width(&header) + 3);
    if room == 0 {
        return header;
    }
    if splash && up_next_ready.is_none() {
        return header;
    }
    let up_next_span = |ready: usize| {
        Span::styled(
            format!("Up Next: {} ready", grouped(ready)),
            if ready > 0 { SUCCESS } else { MUTED },
        )
    };
    if !splash && room >= line_width(&context) + 4 {
        if let Some(ready) = up_next_ready {
            if !context.spans.is_empty() {
                context.push_span(Span::styled(" · ", MUTED));
            }
            context.push_span(up_next_span(ready));
        }
        if probe_error.is_some() {
            if !context.spans.is_empty() {
                context.push_span(Span::styled(" · ", MUTED));
            }
            context.push_span(Span::styled("prowlarr unreachable", ERROR));
        } else if let Some(count) = indexer_count {
            if !context.spans.is_empty() {
                context.push_span(Span::styled(" · ", MUTED));
            }
            context.push_span(Span::styled(
                format!("{count} indexer{}", if count == 1 { "" } else { "s" }),
                MUTED,
            ));
        }
        if library.is_none() || rescanning {
            if !context.spans.is_empty() {
                context.push_span(Span::styled(" · ", MUTED));
            }
            context.push_span(Span::styled("library scanning…", MUTED));
        }
    } else if splash && let Some(ready) = up_next_ready {
        context.push_span(up_next_span(ready));
    }
    if context.spans.is_empty() {
        return header;
    }
    let mut context = ellipsize_line(&context, room);
    header.push_span(" ".repeat(room.saturating_sub(line_width(&context)) + 1));
    header.spans.append(&mut context.spans);
    header
}

pub fn owned_show_banner_overhead(hidden: usize) -> usize {
    let noun = if hidden == 1 { "release" } else { "releases" };
    let count = grouped(hidden);
    cell_len(LIB_GLYPH) + 1 + cell_len(&format!(" — {count} {noun} hidden · l show"))
}

pub fn owned_banner(width: usize, title: Option<&str>, hidden: usize) -> Line<'static> {
    let noun = if hidden == 1 { "release" } else { "releases" };
    let count = grouped(hidden);
    if let Some(title) = title {
        let prefix_cells = cell_len(LIB_GLYPH) + 1;
        let middle = format!(" is already owned — {count} {noun} hidden · ");
        let action_cells = cell_len("l show");
        let title_room = width.saturating_sub(prefix_cells + cell_len(&middle) + action_cells);
        if title_room >= 8 {
            let fitted = ellipsize(&terminal_text(title), title_room);
            return Line::from(vec![
                Span::styled(format!("{LIB_GLYPH} "), WARNING.patch(BOLD)),
                Span::styled(fitted, WARNING.patch(BOLD)),
                Span::styled(middle, WARNING),
                Span::styled("l", WARNING.patch(BOLD)),
                Span::styled(" show", WARNING),
            ]);
        }
    }
    let candidates = [
        format!("{count} owned {noun} hidden · "),
        format!("{count} {noun} hidden · "),
        format!("{count} hidden · "),
    ];
    let body = candidates
        .iter()
        .find(|text| cell_len(LIB_GLYPH) + 1 + cell_len(text) + cell_len("l show") <= width)
        .unwrap_or(&candidates[2]);
    let line = Line::from(vec![
        Span::styled(format!("{LIB_GLYPH} "), WARNING.patch(BOLD)),
        Span::styled(body.clone(), WARNING),
        Span::styled("l", WARNING.patch(BOLD)),
        Span::styled(" show", WARNING),
    ]);
    ellipsize_line(&line, width)
}

pub fn owned_show_banner(width: usize, status: &str, hidden: usize) -> Line<'static> {
    let noun = if hidden == 1 { "release" } else { "releases" };
    let count = grouped(hidden);
    let prefix_cells = cell_len(LIB_GLYPH) + 1;
    let middle = format!(" — {count} {noun} hidden · ");
    let action_cells = cell_len("l show");
    let status_room = width.saturating_sub(prefix_cells + cell_len(&middle) + action_cells);
    if status_room < 8 {
        return owned_banner(width, None, hidden);
    }
    let fitted = ellipsize(&terminal_text(status), status_room);
    Line::from(vec![
        Span::styled(format!("{LIB_GLYPH} "), WARNING.patch(BOLD)),
        Span::styled(fitted, WARNING),
        Span::styled(middle, WARNING),
        Span::styled("l", WARNING.patch(BOLD)),
        Span::styled(" show", WARNING),
    ])
}

pub(super) fn results_heading(
    request: &SearchRequest,
    matched: Option<&[IndexerRef]>,
    width: usize,
) -> String {
    let mut heading = if request.browse { "Browse" } else { "Search" }.to_owned();
    if let Some(categories) = request.categories.as_ref().filter(|c| !c.is_empty()) {
        let names = categories
            .iter()
            .map(|id| category_name(id).map_or_else(|| format!("cat {id}"), str::to_owned))
            .collect::<Vec<_>>();
        heading.push_str(&format!(": {}", names.join(", ")));
    } else if request.browse {
        heading.push_str(": All categories");
    }
    if let Some(indexer) = &request.indexer {
        let shown = matched.filter(|indexers| !indexers.is_empty()).map_or_else(
            || terminal_text(indexer),
            |indexers| {
                terminal_text(
                    &indexers
                        .iter()
                        .map(|indexer| indexer.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            },
        );
        let room = if width >= TuiWidth::COMFORTABLE {
            32
        } else {
            16
        };
        heading.push_str(&format!(" · indexer {}", ellipsize(&shown, room)));
    }
    heading
}

pub(super) fn sort_label(filters: &TuiFilters, request: &SearchRequest) -> String {
    if filters.season_sort {
        "season".into()
    } else if filters.preferred_title(request).is_some() {
        "title match + quality".into()
    } else {
        filters.effective.sort_order.to_string()
    }
}

pub(super) fn filters_line(
    filters: &TuiFilters,
    request: &SearchRequest,
    controls: Option<&Controls>,
    width: usize,
) -> Line<'static> {
    let comfortable = width >= TuiWidth::COMFORTABLE;
    let key_for = |action| controls.and_then(|c| c.local_key(action));
    let mut chips = Vec::new();
    let mut add = |action: Option<Local>, value: String| {
        let mut chip = Line::default();
        if let Some(key) = action.and_then(key_for) {
            chip.push_span(Span::styled(format!("{key} "), ACCENT.patch(BOLD)));
        }
        chip.push_span(Span::styled(value, Color::Reset));
        chips.push(chip);
    };
    add(
        Some(Local::Protocol),
        filters.effective.protocol_filter.to_string(),
    );
    let sort = sort_label(filters, request);
    add(
        Some(Local::Sort),
        if key_for(Local::Sort).is_some() {
            sort
        } else {
            format!("sort {sort}")
        },
    );
    if filters.effective.protocol_filter != ProtocolFilter::Usenet {
        add(
            None,
            format!("seed ≥ {}", grouped(&filters.effective.min_seeders)),
        );
    }
    add(
        Some(Local::English),
        if filters.effective.english_only {
            "English only"
        } else {
            "showing foreign"
        }
        .into(),
    );
    if let Some(target) = &request.episode_target {
        add(
            None,
            format!("exact S{:02}E{:02}", target.season, target.episode),
        );
    } else if let Some(season) = query_season(&request.query) {
        add(
            Some(Local::Season),
            if filters.season_only {
                format!("season {season}")
            } else {
                "all seasons".into()
            },
        );
    }
    if filters.effective.kind != KindFilter::All {
        add(Some(Local::Kind), filters.effective.kind.to_string());
    }
    if !filters.effective.resolution.is_empty() {
        add(
            Some(Local::Resolution),
            resolution_label(&filters.effective.resolution),
        );
    }
    if let Some(size) = &filters.effective.max_size_bytes {
        add(None, format!("size ≤ {}", human_size(Some(size))));
    }
    let needle = filters.effective.title_contains.trim();
    if !needle.is_empty() {
        add(
            None,
            format!(
                "title “{}”",
                ellipsize(&terminal_text(needle), if comfortable { 24 } else { 12 })
            ),
        );
    }
    add(
        Some(Local::HideSuspect),
        if filters.effective.hide_suspect {
            "hide suspect"
        } else {
            "showing suspect"
        }
        .into(),
    );
    add(
        Some(Local::HideLibrary),
        if filters.hide_in_library {
            "hide owned"
        } else {
            "showing owned"
        }
        .into(),
    );

    // Fit whole states, never a partial threshold. Only show the shortcut
    // to reveal omitted values where f actually opens the panel.
    let room = width.saturating_sub(2);
    let total = chips.len();
    let mut used = chips.iter().map(line_width).sum::<usize>() + total - 1;
    let separated = used + 2 * (total - 1);
    let gap = if separated <= room { " · " } else { " " };
    if used > room {
        while let Some(last) = chips.pop() {
            used = used.saturating_sub(line_width(&last) + 1);
            let mut more = Line::default();
            if controls.is_some_and(|c| {
                matches!(
                    c.focus(),
                    super::layout::Focus::Results | super::layout::Focus::Pane
                ) && !c.filter_bar_open()
            }) {
                more.push_span(Span::styled("f ", ACCENT.patch(BOLD)));
            }
            more.push_span(Span::styled(
                format!("+{}", total - chips.len()),
                Color::Reset,
            ));
            if used + usize::from(!chips.is_empty()) + line_width(&more) <= room {
                chips.push(more);
                break;
            }
        }
    }
    let mut line = Line::default();
    const LABEL: &str = "Filters: ";
    if LABEL.len() + separated <= room {
        line.push_span(Span::styled(LABEL, BOLD.fg(Color::Reset)));
    }
    for (i, chip) in chips.into_iter().enumerate() {
        if i > 0 {
            line.push_span(Span::styled(gap, MUTED));
        }
        line.spans.extend(chip.spans);
    }
    line
}

pub struct Summary<'a> {
    pub visible: usize,
    pub received: usize,
    pub folded: usize,
    pub packs: usize,
    pub reasons: &'a [String],
    pub in_library: usize,
    pub suspects: usize,
    pub airdates_failed: bool,
}

pub fn summary_line(width: usize, summary: Summary<'_>) -> Line<'static> {
    let mut line = Line::from(vec![
        Span::styled(grouped(summary.visible), BOLD),
        Span::raw(format!(" of {} shown", grouped(summary.received))),
    ]);
    let width = width.saturating_sub(2);
    // Folded alternates still belong to the table. Count only listings
    // outside it as exclusions, and reserve room for that total first.
    let excluded = summary.received - summary.visible - summary.folded;
    let divider = if excluded > 0 {
        format!(" │ {} excluded", grouped(excluded))
    } else {
        String::new()
    };
    let shown_room = width.saturating_sub(cell_len(&divider));
    if summary.folded > 0 {
        let count = grouped(summary.folded);
        let mut folded = String::new();
        for (n, kind) in [
            (summary.packs, "pack"),
            (summary.folded - summary.packs, "version"),
        ] {
            if n > 0 {
                let plural = if n == 1 { "" } else { "s" };
                folded.push_str(&format!(" · {} {kind}{plural} folded", grouped(n)));
            }
        }
        line.push_span(if line_width(&line) + cell_len(&folded) <= shown_room {
            folded
        } else {
            format!(" · {count} folded")
        });
    }
    for (shown, detail, style) in [
        (
            summary.in_library > 0,
            format!(" · {} owned", grouped(summary.in_library)),
            WARNING,
        ),
        (
            summary.suspects > 0,
            format!(" · {} suspect shown", grouped(summary.suspects)),
            ERROR,
        ),
        (
            summary.airdates_failed,
            " · air dates unavailable".to_owned(),
            MUTED,
        ),
    ] {
        if shown && line_width(&line) + cell_len(&detail) <= shown_room {
            line.push_span(Span::styled(detail, style));
        }
    }
    if excluded > 0 {
        line.push_span(Span::styled(divider, BOLD));
        for (i, reason) in summary.reasons.iter().enumerate() {
            let separator = if i == 0 { ": " } else { " · " };
            if line_width(&line) + cell_len(separator) + cell_len(reason) > width {
                line.push_span(Span::styled(" …", MUTED));
                break;
            }
            line.push_span(Span::styled(separator, MUTED));
            line.push_span(Span::raw(reason.clone()));
        }
    }
    ellipsize_line(&line, width)
}

pub fn waiting_summary(searching: &Searching, comfortable: bool) -> Line<'static> {
    let text = if matches!(searching.phase, SearchPhase::Resolving) {
        let needle = ellipsize(
            &terminal_text(searching.request.indexer.as_deref().unwrap_or("")),
            60,
        );
        if comfortable {
            format!("matching indexers against “{needle}” before the search runs")
        } else {
            format!("matching indexers — “{}”", ellipsize(&needle, 24))
        }
    } else if comfortable {
        "searching — rows appear as each indexer answers".to_owned()
    } else {
        "searching — nothing shown yet".to_owned()
    };
    Line::styled(text, MUTED)
}

pub fn search_progress(
    searching: &Searching,
    frame: usize,
    elapsed: Duration,
    comfortable: bool,
) -> Line<'static> {
    let elapsed = elapsed.as_secs();
    let text = if matches!(searching.phase, SearchPhase::Resolving) {
        if comfortable {
            format!(
                "resolving indexer names · {elapsed}s elapsed · {}s timeout",
                INDEXER_RESOLVE_TIMEOUT.as_secs()
            )
        } else {
            format!("resolving indexers · {elapsed}s")
        }
    } else {
        let verb = if searching.request.browse {
            "browsing"
        } else {
            "searching"
        };
        let progress = searching.targets().map_or_else(String::new, |targets| {
            format!(" · {}/{targets} indexers answered", searching.answered())
        });
        let long = if comfortable { " elapsed" } else { "" };
        format!(
            "{verb}{progress} · {elapsed}s{long} · {}s timeout",
            REQUEST_TIMEOUT.as_secs()
        )
    };
    Line::from(vec![
        Span::styled(SPINNER_FRAMES[frame % SPINNER_FRAMES.len()], ACCENT),
        Span::raw(" "),
        Span::raw(text),
    ])
}

pub fn search_warnings(outcome: &SearchOutcome) -> Option<Line<'static>> {
    let issues = &outcome.status.indexers;
    if !issues.incomplete() {
        return None;
    }
    let mut notes: Vec<_> = issues
        .failures
        .iter()
        .map(|failure| format!("indexer {} failed: {}", failure.indexer.name, failure.error))
        .collect();
    if issues.skipped_indexers > 0 {
        notes.push(invalid_rows_note("indexer", issues.skipped_indexers));
    }
    if issues.skipped_releases > 0 {
        notes.push(invalid_rows_note("release", issues.skipped_releases));
    }
    Some(Line::styled(
        format!("⚠ {}", terminal_text(&notes.join(" · "))),
        WARNING,
    ))
}

pub fn library_status(
    library: Option<&LibraryScan>,
    warnings: &[String],
    rescanning: bool,
    media_dir: Option<&Path>,
    comfortable: bool,
) -> Option<Line<'static>> {
    if library.is_none() {
        let text = if comfortable {
            let place = media_dir.map_or_else(String::new, |path| {
                format!(" ({})", terminal_text(&path.display().to_string()))
            });
            format!("⋯ library scan running{place} — {LIB_GLYPH} flags fill in when it lands")
        } else {
            format!("⋯ library scan running — {LIB_GLYPH} fills in later")
        };
        return Some(Line::styled(text, MUTED));
    }
    let mut line = Line::default();
    if rescanning {
        line.push_span(Span::styled(
            "⋯ library scan running — keeping previous matches",
            MUTED,
        ));
    }
    if !warnings.is_empty() {
        if rescanning {
            line.push_span("\n");
        }
        line.push_span(Span::styled(
            format!("⚠ {}", terminal_text(&warnings.join(" · "))),
            WARNING,
        ));
    }
    (!line.spans.is_empty()).then_some(line)
}

pub fn narrow_warning(width: usize) -> Option<Line<'static>> {
    (width < TuiWidth::FLOOR).then(|| {
        Line::styled(
            format!(
                "⚠ below the {}-column floor — columns and labels drop out",
                TuiWidth::FLOOR
            ),
            WARNING,
        )
    })
}

pub fn picks_suffix(count: usize, more: bool) -> Line<'static> {
    Line::from(vec![
        Span::styled(" · ", MUTED),
        Span::styled(format!("{SELECTED_GLYPH} "), ACCENT),
        Span::styled(
            format!("{count} {}picked", if more { "more " } else { "" }),
            BOLD,
        ),
    ])
}

pub fn selection_text(releases: &[&Release], in_library: usize) -> Line<'static> {
    let (total, unknown) = super::presentation::size_total(releases);
    let floor = if unknown { "≥ " } else { "" };
    let mut line = Line::from(vec![
        Span::styled(format!("{SELECTED_GLYPH} "), ACCENT),
        Span::styled(format!("{} picked · {floor}{total}", releases.len()), BOLD),
    ]);
    if in_library > 0 {
        line.push_span(Span::styled(format!(" · {in_library} owned"), WARNING));
    }
    line
}

pub fn status_is_tall(line: &Line<'_>, width: usize, reserve_pending: bool) -> bool {
    reserve_pending
        || line.spans.iter().any(|span| span.content.contains('\n'))
        || line_width(line) > width.saturating_sub(6).max(1)
}

pub fn details_text(
    release: &Release,
    library_match: Option<&str>,
    suspect: Option<&Suspicion>,
    width: usize,
    now: UtcDateTime,
) -> Vec<Line<'static>> {
    const QUALITY_LABEL: &str = "quality   ";
    const HASH_LABEL: &str = "infohash  ";
    let comfortable = width >= TuiWidth::COMFORTABLE;
    let room = width.saturating_sub(2).max(2);
    let mut lines = wrap_text(&Line::styled(terminal_text(&release.title), BOLD), room);
    let marker = kind_marker(&release.title, true);
    let kind = match (release_kind(&release.title), marker.split_once('E')) {
        (Kind::Unknown, Some((season, episodes))) => format!("episodes E{episodes} ({season}) · "),
        (Kind::Unknown, None) => String::new(),
        (Kind::Pack, _) => format!("season pack: {marker} · "),
        (Kind::Episode, _) => format!("episode: {marker} · "),
    };
    let mut quality = release_quality(&release.title);
    let label = format!("{kind}{QUALITY_LABEL}");
    let quality_room = room.saturating_sub(cell_len(&label)).max(10);
    if quality.spans.is_empty() {
        quality.push_span(Span::styled("—", MUTED));
    }
    if line_width(&quality) > quality_room {
        quality = ellipsize_line(&quality, quality_room);
    }
    quality.spans.insert(0, Span::styled(label, MUTED));
    // Preserve the aligned label's spaces when there is no wrap.
    if line_width(&quality) <= room {
        lines.push(quality);
    } else {
        lines.extend(wrap_text(&quality, room));
    }
    let evidence = language_evidence(&release.title);
    let mut lang_parts = Vec::new();
    if !evidence.audio.is_empty() {
        let audio = evidence.audio.into_iter().collect::<Vec<_>>().join(", ");
        let suffix = if evidence.unnamed_audio {
            " (other tracks unnamed)"
        } else {
            ""
        };
        lang_parts.push(format!("audio languages: {audio}{suffix}"));
    }
    if !evidence.subtitles.is_empty() {
        let subtitles = evidence
            .subtitles
            .into_iter()
            .collect::<Vec<_>>()
            .join(", ");
        lang_parts.push(format!("subtitles: {subtitles}"));
    }
    if !lang_parts.is_empty() {
        lines.extend(wrap_text(
            &Line::styled(lang_parts.join(" · "), MUTED),
            room,
        ));
    }
    let mut meta = release_meta(release);
    if line_width(&meta) > room {
        meta = Line::styled(ellipsize(&super::presentation::plain(&meta), room), MUTED);
    }
    lines.push(meta);
    let mut context = Vec::new();
    if let Some(published) = release.published {
        context.push(format!(
            "published {} ({} ago)",
            published.date(),
            human_age(Some(published), now)
        ));
    }
    if let Some(category) = &release.category {
        context.push(terminal_text(category));
    }
    if let Some(files) = &release.files {
        context.push(format!(
            "{} file{}",
            grouped(files),
            if files == &1.into() { "" } else { "s" }
        ));
    }
    if !context.is_empty() {
        lines.push(Line::styled(ellipsize(&context.join(" · "), room), MUTED));
    }
    if let Some(suspect) = suspect {
        lines.extend(wrap_text(&suspect_warning(suspect), room));
    }
    if !release.can_grab() {
        lines.extend(wrap_text(
            &Line::styled(
                format!("{NOT_GRABBABLE_GLYPH} not grabbable — no GUID/indexerId"),
                MUTED,
            ),
            room,
        ));
    }
    if let Some(matched) = library_match {
        let mut library = Line::from(Span::styled(
            format!("{LIB_GLYPH} owned — {}", terminal_text(matched)),
            WARNING,
        ));
        if comfortable && release.can_grab() {
            library.push_span(Span::styled(" · still grabbable", MUTED));
        }
        lines.extend(wrap_text(&library, room));
    }
    let label = Line::from(Span::styled(HASH_LABEL, MUTED));
    let hash = Line::raw(
        release
            .info_hash
            .as_deref()
            .filter(|hash| !hash.is_empty())
            .map_or_else(|| "—".into(), terminal_text),
    );
    if room >= HASH_LABEL.len() + 2 {
        lines.extend(hanging_indent(&label, &hash, room));
    } else {
        let mut full = label;
        full.spans.extend(hash.spans);
        lines.extend(wrap_text(&full, room));
    }
    lines
}

/// What the splash says about Up Next: it offers Ctrl+N only when the
/// dialog can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpNextCue {
    /// Ctrl+N opens it; the header carries the ready count.
    Offer,
    /// It opens once the library scan lands.
    AfterScan,
    /// It cannot open, for this reason.
    Off(&'static str),
}

pub struct Splash<'a> {
    pub focus: super::layout::Focus,
    pub probe_error: Option<&'a str>,
    pub indexer_count: Option<usize>,
    pub library: Option<&'a LibraryScan>,
    pub up_next: UpNextCue,
    /// Session queries, oldest first; empty when history is off.
    pub recent: &'a [String],
    /// Cells the pane draws in.
    pub width: usize,
}

const SPLASH_RECENT: usize = 3;

/// The idle screen, most useful first. The renderer adds branding only
/// after reserving space for these lines, including wrapped status text.
pub fn splash_text(splash: &Splash<'_>) -> Vec<Line<'static>> {
    let key = |text: &'static str| Span::styled(text, ACCENT.patch(BOLD));
    let label = |text: String| Span::styled(text, MUTED);
    let mut lines = Vec::new();
    if let Some(err) = splash.probe_error {
        lines.push(Line::styled(
            format!("✗ prowlarr: {}", ellipsize(&terminal_text(err), 100)),
            ERROR,
        ));
    }
    let mut status = Line::default();
    use super::layout::Focus;
    if splash.probe_error.is_some() && splash.focus == Focus::Pane {
        status.push_span(key("r"));
        status.push_span(label(" retries · ".into()));
        status.push_span(key("/"));
        status.push_span(label(" edit query anyway".into()));
    } else if splash.probe_error.is_some() {
        status.push_span(label("indexers unavailable".into()));
    } else if let Some(count) = splash.indexer_count {
        status.push_span(Span::styled("✓ ", SUCCESS));
        status.push_span(label(format!(
            "prowlarr ok · {count} indexer{}",
            if count == 1 { "" } else { "s" }
        )));
    } else {
        status.push_span(label("prowlarr — checking…".into()));
    }
    status.push_span(label(match splash.library {
        None => " · library scanning…".into(),
        Some(library) => library_counts(library).map_or_else(
            || " · library check off".into(),
            |counts| format!(" · library index ready ({counts})"),
        ),
    }));
    lines.push(status);
    lines.push(match splash.up_next {
        UpNextCue::Offer => Line::from(vec![
            key("Ctrl+N"),
            label(" Up Next — check running shows".into()),
        ]),
        UpNextCue::AfterScan => Line::styled("Up Next — opens after the library scan", MUTED),
        UpNextCue::Off(reason) => Line::styled(format!("Up Next off — {reason}"), MUTED),
    });
    // Not Esc: over legacy SSH an Esc then b can arrive as Alt+b.
    if matches!(splash.focus, Focus::Query | Focus::Pane) {
        let mut browse = Line::default();
        if splash.focus == Focus::Query {
            browse.push_span(key("Ctrl+G"));
            browse.push_span(label(" then ".into()));
        }
        browse.push_span(key("b"));
        browse.push_span(label(" browse a category".into()));
        if splash.focus == Focus::Pane {
            browse.push_span(label(" · ".into()));
            browse.push_span(key("?"));
            browse.push_span(label(" help".into()));
        }
        if splash.probe_error.is_some() {
            browse.push_span(label(" · check connection: trova --doctor".into()));
        }
        lines.push(browse);
    }
    if !splash.recent.is_empty() {
        lines.push(Line::default());
        lines.push(Line::styled("Recent searches", BOLD));
        let room = splash.width.saturating_sub(2).max(1);
        lines.extend(
            splash
                .recent
                .iter()
                .rev()
                .take(SPLASH_RECENT)
                .map(|query| Line::raw(format!("  {}", ellipsize(&terminal_text(query), room)))),
        );
    }
    lines
}

pub(super) fn splash_logo(width: usize, spare_rows: usize) -> Vec<Line<'static>> {
    const TAGLINE: &str = "search prowlarr · pick releases · hand them back";
    const MIDDLE: &str = "    ██      ████████     ";
    const COMPACT: &str = "▀█▀ █▀█  ";
    let accent = |text: &'static str| Span::styled(text, ACCENT);
    let name = Span::styled(APP_NAME, BOLD);
    if spare_rows >= 6 && width >= cell_len(MIDDLE) + cell_len(TAGLINE) {
        vec![
            Line::from(accent("██████████  ████████")),
            Line::from(vec![accent("    ██      ██      ██   "), name]),
            Line::from(vec![accent(MIDDLE), Span::styled(TAGLINE, MUTED)]),
            Line::from(accent("    ██      ██    ██")),
            Line::from(accent("    ██      ██      ██")),
            Line::default(),
        ]
    } else if spare_rows >= 3 && width >= cell_len(COMPACT) + APP_NAME.len() {
        vec![
            Line::from(vec![accent(COMPACT), name]),
            Line::from(accent(" █  █▀▄")),
            Line::default(),
        ]
    } else {
        Vec::new()
    }
}

pub fn zero_results_text(
    request: &SearchRequest,
    model: &RowModel,
    filters: &TuiFilters,
    focus: super::layout::Focus,
) -> Vec<Line<'static>> {
    use super::layout::Focus;

    let mut lines = vec![
        Line::styled(
            format!("0 matches for {}", terminal_text(&request.label())),
            BOLD,
        ),
        Line::default(),
    ];
    let season = query_season(&request.query);
    let needle = filters.effective.title_contains.trim();
    let reason = if let Some((prepared, outcome)) = model.prepared().zip(model.outcome()) {
        if prepared.received_count == 0 {
            let failed = outcome.status.indexers.failures.len();
            let ok = outcome.target_count.saturating_sub(failed);
            let mut scope = format!("{ok} indexer{} answered", if ok == 1 { "" } else { "s" });
            if failed > 0 {
                scope.push_str(&format!("; {failed} failed"));
            }
            scope + "; no usable releases returned"
        } else if outcome.other_episodes > 0 && outcome.is_empty() {
            "no returned title confirms this show and episode".to_owned()
        } else if prepared.deduplicated_count == 0 {
            let count = outcome.len();
            if outcome.other_episodes > 0 {
                if count == 1 {
                    "1 exact listing; it does not pass the filters".to_owned()
                } else {
                    format!("{} exact listings; none pass the filters", grouped(count))
                }
            } else if count == 1 {
                "1 returned by Prowlarr; it does not pass the filters".to_owned()
            } else {
                format!(
                    "{} returned by Prowlarr; none pass the filters",
                    grouped(count)
                )
            }
        } else if model.kind_hidden > 0 && model.unhidden_count() == 0 {
            let noun = if model.kind_hidden == 1 {
                "release"
            } else {
                "releases"
            };
            format!("{} {noun} hidden by kind", grouped(model.kind_hidden))
        } else if model.resolution_hidden > 0 && model.unhidden_count() == 0 {
            let noun = if model.resolution_hidden == 1 {
                "release"
            } else {
                "releases"
            };
            format!(
                "{} {noun} at other resolutions hidden",
                grouped(model.resolution_hidden)
            )
        } else if model.foreign_hidden > 0 && model.unhidden_count() == 0 {
            let noun = if model.foreign_hidden == 1 {
                "release"
            } else {
                "releases"
            };
            format!(
                "{} foreign-language {noun} hidden",
                grouped(model.foreign_hidden)
            )
        } else if filters.effective.hide_suspect
            && model.suspect_hidden > 0
            && model.unhidden_count() == 0
        {
            if model.suspect_hidden == 1 {
                "1 match hidden as suspect (unaired or archive)".to_owned()
            } else {
                format!(
                    "{} matches hidden as suspect (unaired or archive)",
                    grouped(model.suspect_hidden)
                )
            }
        } else if filters.hide_in_library
            && model.library_check_active()
            && model.unhidden_count() > 0
        {
            if needle.is_empty() {
                if model.library_hidden == 1 {
                    "1 match; it is already owned and hidden".to_owned()
                } else {
                    format!(
                        "{} match; all are already owned and hidden",
                        grouped(model.library_hidden)
                    )
                }
            } else {
                "title matched but every row is already owned and hidden".to_owned()
            }
        } else if let Some(season) = season.filter(|_| model.season_hidden > 0) {
            if model.season_hidden == 1 {
                format!("1 match; it is not season {season}")
            } else {
                format!(
                    "{} match; none are season {season}",
                    grouped(model.season_hidden)
                )
            }
        } else if !needle.is_empty() {
            format!("no rows match title “{}”", terminal_text(needle))
        } else {
            "No rows to display under the current filters.".to_owned()
        }
    } else {
        "No rows to display under the current filters.".to_owned()
    };
    lines.extend([Line::styled(reason, MUTED), Line::default()]);
    // While editing, these letters are text, not result shortcuts.
    if !matches!(focus, Focus::Pane | Focus::Results) {
        lines.push(Line::raw("Ctrl+G   back to result shortcuts"));
        return lines;
    }
    // No local filter can recover an empty reply or another episode.
    if model.outcome().is_none_or(SearchOutcome::is_empty) {
        lines.push(Line::raw("/   try another query"));
        lines.push(Line::raw(
            "f   change category or indexer, then Enter to search",
        ));
        lines.push(Line::raw("r   repeat this search"));
        return lines;
    }
    if model.excluded_by(ExclusionReason::Title) > 0 {
        lines.push(Line::raw("Ctrl+F   edit the title filter"));
    }
    if model.excluded_by(ExclusionReason::Protocol) > 0 {
        let next = cycle_next(filters.effective.protocol_filter, &PROTOCOL_CYCLE);
        let verb = if next == ProtocolFilter::Any {
            "widen"
        } else {
            "cycle"
        };
        lines.push(Line::raw(format!("p   {verb} protocol (→ {next})")));
    }
    match (
        model.excluded_by(ExclusionReason::Size) > 0,
        model.excluded_by(ExclusionReason::Seeders) > 0,
    ) {
        (true, true) => lines.push(Line::raw("f   raise max size · lower min seeders")),
        (true, false) => lines.push(Line::raw("f   raise or clear max size")),
        (false, true) => lines.push(Line::raw("f   lower min seeders")),
        (false, false) => {}
    }
    if model.kind_hidden > 0 {
        lines.push(Line::raw("m cycles packs → episodes → all"));
    }
    if model.resolution_hidden > 0 {
        lines.push(Line::raw("v   change resolution"));
    }
    if filters.hide_in_library && model.library_check_active() && model.library_hidden > 0 {
        lines.push(Line::raw("l   show owned"));
    }
    if filters.effective.hide_suspect && model.suspect_hidden > 0 {
        lines.push(Line::raw("x   show suspect releases"));
    }
    if model.foreign_hidden > 0 {
        lines.push(Line::raw("e   show foreign-language releases"));
    }
    if model.season_hidden > 0 {
        lines.push(Line::raw("t   show every season"));
    }
    lines.push(Line::raw("/   edit the query"));
    lines
}

pub fn error_text(error: &str, can_restore: bool) -> Vec<Line<'static>> {
    // The footer owns retry and back: while editing, those keys do
    // something else and should not be advertised as result actions.
    let mut lines = vec![Line::styled(format!("✗ {}", terminal_text(error)), ERROR)];
    if can_restore {
        lines.push(Line::styled("Previous results are still available.", MUTED));
    }
    lines
}
