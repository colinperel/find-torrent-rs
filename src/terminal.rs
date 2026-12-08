//! Human-facing CLI rendering, status spinners, and interactive prompts.
//!
//! Tracker-supplied values are sanitized with the shared formatting helpers
//! before they reach a terminal. Layout reproduces the reference console
//! renderer cell for cell: word wrapping at the console width, table column
//! sizing, and the pipe-width rules, so piped logs read the same.
//!
//! Every writer returns `io::Result` and flushes before returning, so output
//! is on screen before any request that follows it and a closed pipe surfaces
//! as `io::ErrorKind::BrokenPipe` instead of a panic.
//!
//! Provenance: the layout engine below is a Rust port written from the source
//! of Rich 14.3.4 (<https://github.com/Textualize/rich>), Copyright (c) 2020
//! Will McGugan, MIT License; see `third_party/licenses/rich-MIT.txt`. Ported:
//! `console.py` (`Console.size` width rules, `is_terminal`,
//! `is_dumb_terminal`, color-system detection), `table.py`
//! (`_calculate_column_widths`, `_collapse_widths`, `_measure_column`,
//! `_get_padding_width`, `_get_cells` padding, `_render`), `_ratio.py`
//! (`ratio_distribute`, `ratio_reduce`), `_wrap.py` (`words`,
//! `divide_line`), `cells.py` (`set_cell_size`, `chop_cells`), `text.py`
//! (`Text.wrap`, `truncate`, `rstrip_end`, `__rich_measure__`),
//! `containers.py` (`Lines.justify`), `measure.py` (`Measurement`), and
//! `padding.py`. The "dots" spinner frames and interval come from Rich's
//! `_spinners.py`, which takes them from cli-spinners
//! (<https://github.com/sindresorhus/cli-spinners>), Copyright (c) Sindre
//! Sorhus, MIT License; see `third_party/licenses/cli-spinners-MIT.txt`.
//! Changes from the original: translated to Rust; reduced to
//! the two table shapes used here (headed SIMPLE_HEAD without edges, and a
//! collapsed-padding grid) with horizontal padding only; the all-unwrappable
//! collapse path only; styles reduced to bold, dim, and standard foreground
//! colors; shared versioned Rich cell widths; explicit signed
//! arithmetic; and console widths capped at `MAX_CONSOLE_WIDTH`.

use crate::formatting::{
    SeedTier, cell_len, cell_spans, confirmation_summary, ellipsize, ellipsize_middle, grouped,
    human_age, human_size, measure_cells, printable, seed_tier, shared_target_omissions,
    terminal_lines, terminal_text,
};
use crate::library::LibraryScan;
use crate::models::{
    GrabSummary, IndexerRef, Magnitude, ProtocolFilter, RESOLUTIONS, Release, ReleaseProtocol,
};
use crate::results::{ExclusionReason, FilteredResults, Filters, LaunchFilters, Suspicion};
use crate::titles::{KindFilter, casefold};
use chrono::Utc;
use std::collections::BTreeMap;
use std::future::Future;
use std::io::{self, IsTerminal, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

mod input;
pub use input::{LineEditor, Terminal, install_line_editor};

pub(crate) fn displayed_seed_floor(filters: &Filters) -> Option<&Magnitude> {
    matches!(
        filters.protocol_filter,
        ProtocolFilter::Torrent | ProtocolFilter::Any
    )
    .then_some(&filters.min_seeders)
}

/// Width of piped output when `COLUMNS` is unset.
const PIPE_WIDTH: usize = 200;
/// Piped listings grow toward their widest row, up to this many cells.
const MAX_PIPE_WIDTH: usize = 500;
const MAX_TITLE_LEN: usize = 110;
/// Widest console honored. Terminals report at most `u16::MAX` columns; an
/// explicit `COLUMNS` beyond it would only pad lines toward unbounded memory.
const MAX_CONSOLE_WIDTH: usize = u16::MAX as usize;
/// Rich's "dots" spinner, from cli-spinners (see the module notice).
const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const SPINNER_INTERVAL: Duration = Duration::from_millis(80);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationAction {
    Proceed,
    Edit,
    Cancel,
}

/// Work a status spinner can name.
#[derive(Debug, Clone, Copy)]
pub enum Activity<'a> {
    Searching(&'a str),
    Browsing,
    ResolvingIndexers(&'a str),
    /// The 1-based listing position being sent.
    Grabbing(usize),
}

/// One displayed listing row with its overlays.
#[derive(Debug, Clone)]
pub struct DisplayRow<'a> {
    pub release: &'a Release,
    pub library_match: Option<String>,
    pub suspect: Option<&'a Suspicion>,
}

/// Everything the human listing and its summary report.
pub struct Listing<'a> {
    pub rows: &'a [DisplayRow<'a>],
    pub query: &'a str,
    pub browse: bool,
    pub launch: &'a LaunchFilters,
    pub results: &'a FilteredResults,
    pub matched_indexers: Option<&'a [IndexerRef]>,
    pub library: &'a LibraryScan,
}

/// Reports the controlling terminal's current column count.
pub type ColumnsProbe = Arc<dyn Fn() -> Option<usize> + Send + Sync>;

/// Terminal facts that decide color, width, spinners, and prompting.
#[derive(Clone, Default)]
pub struct TerminalEnv {
    pub stdin_tty: bool,
    pub stdout_tty: bool,
    pub stderr_tty: bool,
    /// Asked at each render, so output follows terminal resizes unless a
    /// width is pinned (`COLUMNS`, pipes, dumb terminals).
    pub terminal_columns: Option<ColumnsProbe>,
    /// `TERM`, `NO_COLOR`, `COLUMNS`, `LINES`, `FORCE_COLOR`,
    /// `TTY_COMPATIBLE`, `TTY_INTERACTIVE`.
    pub vars: BTreeMap<String, String>,
}

const ENV_VARS: [&str; 7] = [
    "TERM",
    "NO_COLOR",
    "COLUMNS",
    "LINES",
    "FORCE_COLOR",
    "TTY_COMPATIBLE",
    "TTY_INTERACTIVE",
];

impl TerminalEnv {
    pub fn detect() -> Self {
        let (stdin_tty, stdout_tty, stderr_tty) = (
            io::stdin().is_terminal(),
            io::stdout().is_terminal(),
            io::stderr().is_terminal(),
        );
        let terminal_columns = (stdin_tty || stdout_tty || stderr_tty)
            .then(|| Arc::new(standard_stream_columns) as ColumnsProbe);
        let vars = ENV_VARS
            .iter()
            .filter_map(|&name| {
                std::env::var_os(name)
                    .map(|value| (name.to_owned(), value.to_string_lossy().into_owned()))
            })
            .collect();
        Self {
            stdin_tty,
            stdout_tty,
            stderr_tty,
            terminal_columns,
            vars,
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(String::as_str)
    }

    fn number(&self, name: &str) -> Option<usize> {
        self.var(name)
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|v| v.parse().ok())
    }

    /// Whether a stream accepts escape sequences, honoring the
    /// `TTY_COMPATIBLE` and `FORCE_COLOR` overrides.
    fn escapes(&self, is_tty: bool) -> bool {
        match self.var("TTY_COMPATIBLE") {
            Some("0") => return false,
            Some("1") => return true,
            _ => {}
        }
        match self.var("FORCE_COLOR") {
            Some(value) => !value.is_empty(),
            None => is_tty,
        }
    }

    fn dumb(&self, is_tty: bool) -> bool {
        self.escapes(is_tty)
            && self.var("TERM").is_some_and(|t| {
                t.eq_ignore_ascii_case("dumb") || t.eq_ignore_ascii_case("unknown")
            })
    }

    /// Whether a stream is a terminal that takes escape sequences: they are
    /// on and the terminal is not dumb. Color preferences do not change it.
    fn capable(&self, is_tty: bool) -> bool {
        self.escapes(is_tty) && !self.dumb(is_tty)
    }

    fn ansi(&self, is_tty: bool, no_color: bool) -> Ansi {
        if !self.capable(is_tty) {
            Ansi::Off
        } else if no_color || self.var("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            Ansi::Attributes
        } else {
            Ansi::Full
        }
    }

    /// Rich's interactivity: a non-dumb terminal unless `TTY_INTERACTIVE`
    /// forces it either way.
    fn interactive(&self, is_tty: bool) -> bool {
        match self.var("TTY_INTERACTIVE") {
            Some("0") => false,
            Some("1") => true,
            _ => self.escapes(is_tty) && !self.dumb(is_tty),
        }
    }

    /// A pinned width, or `None` to follow the terminal. Pipes default to a
    /// wide fixed width so logs keep whole titles; an explicit `COLUMNS`
    /// wins; a dumb terminal without `LINES` is 80 wide.
    fn width(&self, is_tty: bool) -> Option<usize> {
        let fixed = if is_tty || self.var("COLUMNS").is_some() {
            self.number("COLUMNS")
        } else {
            Some(PIPE_WIDTH)
        };
        match fixed {
            Some(width) if self.number("LINES").is_some() => Some(width),
            _ if self.dumb(is_tty) => Some(80),
            fixed => fixed,
        }
    }

    fn console(&self, is_tty: bool, no_color: bool) -> Console {
        Console {
            fixed: Mutex::new(self.width(is_tty)),
            probe: self.terminal_columns.clone(),
            ansi: self.ansi(is_tty, no_color),
        }
    }
}

/// The window width of the first standard stream that is a terminal, in
/// Rich's order (stdin, stdout, stderr). The streams are asked rather than
/// the controlling terminal, which may be a different one.
#[cfg(unix)]
fn standard_stream_columns() -> Option<usize> {
    use std::os::fd::AsFd;
    [
        rustix::termios::tcgetwinsize(io::stdin().as_fd()),
        rustix::termios::tcgetwinsize(io::stdout().as_fd()),
        rustix::termios::tcgetwinsize(io::stderr().as_fd()),
    ]
    .into_iter()
    .find_map(Result::ok)
    .map(|size| usize::from(size.ws_col))
}

#[cfg(not(unix))]
fn standard_stream_columns() -> Option<usize> {
    crossterm::terminal::size()
        .ok()
        .map(|(columns, _)| usize::from(columns))
}

/// All human-facing rendering and prompts.
pub struct TerminalUi {
    json: bool,
    stdin_tty: bool,
    stdout_tty: bool,
    columns_env: bool,
    spinner: bool,
    out_console: Console,
    err_console: Console,
    out: Mutex<Box<dyn Write + Send>>,
    err: Mutex<Box<dyn Write + Send>>,
    /// How prompts edit on standard output's terminal.
    editing: Terminal,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TerminalUi {
    pub fn new(no_color: bool, json: bool) -> Self {
        Self::with_env(
            no_color,
            json,
            &TerminalEnv::detect(),
            Box::new(io::stdout()),
            Box::new(io::stderr()),
        )
    }

    /// Render for `env` into the given streams. Prompts on terminals still
    /// edit on the process's standard input and output.
    pub fn with_env(
        no_color: bool,
        json: bool,
        env: &TerminalEnv,
        out: Box<dyn Write + Send>,
        err: Box<dyn Write + Send>,
    ) -> Self {
        Self {
            json,
            stdin_tty: env.stdin_tty,
            stdout_tty: env.stdout_tty,
            columns_env: env.var("COLUMNS").is_some(),
            spinner: !json && env.stdout_tty && env.interactive(env.stdout_tty),
            out_console: env.console(env.stdout_tty, no_color),
            err_console: env.console(env.stderr_tty, no_color),
            out: Mutex::new(out),
            err: Mutex::new(err),
            editing: Terminal {
                name: env.var("TERM").map(str::to_owned),
                escapes: env.capable(env.stdout_tty),
            },
        }
    }

    pub fn can_prompt(&self) -> bool {
        !self.json && self.is_interactive()
    }

    /// Both stdin and stdout are terminals.
    pub fn is_interactive(&self) -> bool {
        self.stdin_tty && self.stdout_tty
    }

    /// Current stdout width; a piped listing widens it to fit its rows.
    pub fn width(&self) -> usize {
        self.out_console.width()
    }

    fn write_out(&self, text: &str) -> io::Result<()> {
        let mut out = lock(&self.out);
        out.write_all(text.as_bytes())?;
        out.flush()
    }

    fn write_err(&self, text: &str) -> io::Result<()> {
        let mut err = lock(&self.err);
        err.write_all(text.as_bytes())?;
        err.flush()
    }

    /// Await `work` behind a transient spinner on an interactive stdout.
    /// Spinner drawing is cosmetic, so its write errors are ignored. The
    /// cursor stays visible: hiding it would need signal handling to undo
    /// on Ctrl-C.
    pub async fn spin<F: Future>(&self, activity: Activity<'_>, work: F) -> F::Output {
        if !self.spinner {
            return work.await;
        }
        struct Clear<'a>(&'a TerminalUi);
        impl Drop for Clear<'_> {
            fn drop(&mut self) {
                let _ = self.0.write_out("\r\x1b[2K");
            }
        }
        let message = activity.text();
        let mut work = std::pin::pin!(work);
        let mut ticker = tokio::time::interval(SPINNER_INTERVAL);
        let _clear = Clear(self);
        for frame in SPINNER_FRAMES.iter().cycle() {
            tokio::select! {
                biased;
                output = &mut work => return output,
                _ = ticker.tick() => {
                    let mut line = Text::default();
                    line.push(frame, GREEN).push(" ", PLAIN).extend(&message);
                    let width = self.width().saturating_sub(1) as isize;
                    let line = set_cell_size(&line, width.min(line.cells() as isize));
                    let _ = self.write_out(&format!(
                        "\r\x1b[2K{}",
                        self.out_console.ansi.render(&line)
                    ));
                }
            }
        }
        unreachable!("the spinner frames cycle forever")
    }

    pub fn warning(&self, message: &str) -> io::Result<()> {
        self.labeled("warning", message, BOLD_YELLOW)
    }

    pub fn error(&self, message: &str) -> io::Result<()> {
        self.labeled("error", message, BOLD_RED)
    }

    fn labeled(&self, label: &str, message: &str, style: Style) -> io::Result<()> {
        let mut buf = String::new();
        for (index, line) in terminal_lines(message).iter().enumerate() {
            let mut text = Text::default();
            if index == 0 {
                text.push(&format!("{label}: "), style);
            }
            text.push(line, PLAIN);
            self.err_console.print(&mut buf, &text);
        }
        self.write_err(&buf)
    }

    /// Plain stdout lines, such as the TUI's closing grab report.
    pub fn message(&self, message: &str) -> io::Result<()> {
        let mut buf = String::new();
        for line in terminal_lines(message) {
            buf.push_str(&line);
            buf.push('\n');
        }
        self.write_out(&buf)
    }

    /// A dim stdout line cut to the console width, never wrapped.
    pub fn show_status(&self, message: &str) -> io::Result<()> {
        let line: String = message
            .chars()
            .map(|c| if printable(c) { c } else { ' ' })
            .collect();
        let mut buf = String::new();
        self.out_console
            .print_no_wrap(&mut buf, &Text::styled(&line, DIM));
        self.write_out(&buf)
    }

    pub fn render_results(&self, listing: &Listing<'_>) -> io::Result<()> {
        let mut buf = String::new();
        let console = &self.out_console;
        let mut heading = Text::styled("Prowlarr results", BOLD);
        heading.push("  ", BOLD);
        if listing.browse {
            heading.push("recent releases", BOLD_CYAN);
        } else {
            heading.push(&format!("“{}”", terminal_text(listing.query)), BOLD_CYAN);
        }
        console.print(&mut buf, &heading);
        if listing.rows.is_empty() {
            console.print(&mut buf, &Text::styled("No releases matched.", YELLOW));
        } else {
            let piped = !self.stdout_tty;
            let table = self.results_table(listing, piped);
            for line in table.render(console.width()) {
                console.print_line(&mut buf, &line);
            }
        }
        self.summary(&mut buf, listing);
        self.write_out(&buf)
    }

    fn results_table(&self, listing: &Listing<'_>, piped: bool) -> Table {
        let rows = listing.rows;
        let show_protocol = listing.launch.filters.protocol_filter == ProtocolFilter::Any;
        let show_ready = rows.iter().any(|row| !row.release.can_grab());
        let show_library = rows.iter().any(|row| row.library_match.is_some());
        let longest = |cell: fn(&Release) -> &str| {
            rows.iter()
                .map(|row| cell_len(&terminal_text(cell(row.release))))
                .max()
                .unwrap_or(0)
        };
        let longest_title = longest(|r| &r.title);
        let longest_indexer = longest(|r| &r.indexer);

        if piped && !self.columns_env {
            // Grow toward the widest row, capped for readable logs (--json is
            // the lossless format). 55 covers the always-present columns; each
            // optional column claims its cells plus padding.
            let fixed = 55
                + if show_protocol { 10 } else { 0 }
                + if show_ready { 7 } else { 0 }
                + if show_library { 8 } else { 0 };
            self.out_console.set_width(
                MAX_PIPE_WIDTH.min(PIPE_WIDTH.max(longest_title + longest_indexer + fixed)),
            );
        }
        // Titles are middle-ellipsized to the width the table will give the
        // column, so the group and codec at the tail survive. The budget errs
        // short: a short budget costs middle characters, a long one the tail.
        let mut indexer_budget = longest_indexer.max(7);
        if !piped {
            indexer_budget = indexer_budget.min(23);
        }
        let title_budget = (self.width() as i64
            - 44
            - if show_protocol { 12 } else { 0 }
            - if show_ready { 9 } else { 0 }
            - if show_library { 9 } else { 0 }
            - indexer_budget as i64)
            .max(8) as usize;

        let mut columns = vec![
            Column::fixed("#", 3, Justify::Right).style(DIM),
            Column {
                ratio: Some(1),
                min_width: Some(18),
                ..Column::new("Release")
            },
        ];
        if show_protocol {
            columns.push(Column::fixed("Protocol", 8, Justify::Left));
        }
        columns.extend([
            Column::fixed("Seeds", 8, Justify::Right),
            // 11, not 10: binary sizes peak at "1023.99 MiB".
            Column::fixed("Size", 11, Justify::Right),
            Column::fixed("Age", 5, Justify::Right),
            Column {
                // Interactive terminals cap the column; pipes grow to fit.
                max_width: (!piped).then_some(22),
                ..Column::new("Indexer")
            }
            .style(DIM),
        ]);
        if show_ready {
            columns.push(Column::fixed("Ready", 5, Justify::Center));
        }
        if show_library {
            columns.push(Column::fixed("In lib", 6, Justify::Center));
        }

        let now = Utc::now();
        let body = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let release = row.release;
                let seeds = match (release.protocol, release.seeders.as_ref()) {
                    (ReleaseProtocol::Torrent, Some(seeders)) => {
                        Text::styled(&grouped(seeders), seed_style(seeders))
                    }
                    (ReleaseProtocol::Usenet, _) => Text::styled("–", DIM),
                    _ => Text::styled("?", YELLOW),
                };
                let mut cells = vec![
                    Text::styled(&(index + 1).to_string(), PLAIN),
                    Text::styled(
                        &ellipsize_middle(&terminal_text(&release.title), title_budget),
                        PLAIN,
                    ),
                ];
                if show_protocol {
                    cells.push(protocol_text(release.protocol));
                }
                cells.extend([
                    seeds,
                    Text::styled(&human_size(release.size_bytes.as_ref()), CYAN),
                    Text::styled(&human_age(release.published, now), PLAIN),
                    Text::styled(&terminal_text(&release.indexer), PLAIN),
                ]);
                if show_ready {
                    cells.push(if release.can_grab() {
                        Text::styled("yes", GREEN)
                    } else {
                        Text::styled("no", YELLOW)
                    });
                }
                if show_library {
                    cells.push(if row.library_match.is_some() {
                        Text::styled("yes", YELLOW)
                    } else {
                        Text::default()
                    });
                }
                cells.into_iter().map(|cell| vec![cell]).collect()
            })
            .collect();
        Table {
            columns,
            rows: body,
            header: true,
            collapse_padding: false,
        }
    }

    fn summary(&self, buf: &mut String, listing: &Listing<'_>) {
        let console = &self.out_console;
        let results = listing.results;
        let filters = &listing.launch.filters;
        let shown = listing.rows.len();
        let unique = results.deduplicated_count;
        let suspect_hidden = results.count(ExclusionReason::Suspect);
        let foreign_hidden = results.count(ExclusionReason::English);
        let kind_hidden = results.count(ExclusionReason::Kind);
        let resolution_hidden = results.count(ExclusionReason::Resolution);
        let available = unique
            .saturating_sub(suspect_hidden)
            .saturating_sub(foreign_hidden)
            .saturating_sub(kind_hidden)
            .saturating_sub(resolution_hidden);
        let duplicates = results.filtered_count.saturating_sub(unique);
        let count = |n: usize| grouped(n as u64);
        let plural = |n: usize, suffix: &'static str| if n == 1 { "" } else { suffix };

        let mut summary = Text::default();
        summary.push(&format!("{} shown", count(shown)), BOLD);
        summary.push(
            &format!(" · {} unique match{}", count(unique), plural(unique, "es")),
            DIM,
        );
        summary.push(
            &format!(" · {} returned by Prowlarr", count(results.received_count)),
            DIM,
        );
        if duplicates > 0 {
            summary.push(
                &format!(
                    " · {} duplicate{} removed",
                    count(duplicates),
                    plural(duplicates, "s")
                ),
                DIM,
            );
        }
        if available > shown {
            summary.push(
                &format!(
                    " · {} more not shown — use -n {}",
                    count(available - shown),
                    count(available)
                ),
                DIM,
            );
        }
        let in_library = listing
            .rows
            .iter()
            .filter(|row| row.library_match.is_some())
            .count();
        if in_library > 0 {
            summary.push(
                &format!(" · {} already in library", count(in_library)),
                YELLOW,
            );
        }
        let suspects = listing
            .rows
            .iter()
            .filter(|row| row.suspect.is_some())
            .count();
        if suspects > 0 {
            summary.push(
                &format!(" · {} suspect (likely fake)", count(suspects)),
                RED,
            );
        }
        console.print(buf, &summary);

        if foreign_hidden > 0 {
            let line = format!("{} foreign language hidden", count(foreign_hidden));
            console.print(buf, &Text::styled(&line, DIM));
        }
        if kind_hidden > 0 {
            let noun = if filters.kind == KindFilter::Packs {
                "episode"
            } else {
                "pack"
            };
            let line = format!(
                "{} {noun}{} hidden",
                count(kind_hidden),
                plural(kind_hidden, "s")
            );
            console.print(buf, &Text::styled(&line, DIM));
        }
        if resolution_hidden > 0 {
            let line = format!(
                "{} release{} at other resolutions hidden",
                count(resolution_hidden),
                plural(resolution_hidden, "s")
            );
            console.print(buf, &Text::styled(&line, DIM));
        }
        if suspect_hidden > 0 {
            let line = format!(
                "{} suspect release{} hidden (unaired episode or archive file) — \
                 --include-suspect shows them",
                count(suspect_hidden),
                plural(suspect_hidden, "s")
            );
            console.print(buf, &Text::styled(&line, YELLOW));
        }

        let mut line = Text::styled("Filters: ", DIM);
        let segment = |line: &mut Text, value: &str, style: Style, first: bool| {
            if !first {
                line.push(" · ", DIM);
            }
            line.push(value, style);
        };
        segment(
            &mut line,
            &format!("protocol {}", filters.protocol_filter),
            PLAIN,
            true,
        );
        segment(
            &mut line,
            &format!("sort {}", filters.sort_order),
            PLAIN,
            false,
        );
        if let Some(floor) = displayed_seed_floor(filters) {
            let floor = format!("torrent seeders ≥ {}", grouped(floor));
            segment(&mut line, &floor, PLAIN, false);
        }
        if let Some(max) = &filters.max_size_bytes {
            segment(
                &mut line,
                &format!("≤ {}", human_size(Some(max))),
                PLAIN,
                false,
            );
        }
        if !filters.resolution.is_empty() {
            let labels: Vec<_> = RESOLUTIONS
                .iter()
                .filter(|label| filters.resolution.contains(**label))
                .copied()
                .collect();
            segment(
                &mut line,
                &format!("resolution {}", labels.join(",")),
                PLAIN,
                false,
            );
        }
        if filters.kind != KindFilter::All {
            segment(&mut line, &format!("kind {}", filters.kind), PLAIN, false);
        }
        if filters.english_only {
            segment(&mut line, "English only", PLAIN, false);
        }
        let suspect = if filters.hide_suspect {
            "hiding suspect"
        } else {
            "including suspect"
        };
        segment(&mut line, suspect, PLAIN, false);
        if let Some(categories) = &listing.launch.categories {
            let ids: Vec<_> = categories.iter().map(ToString::to_string).collect();
            segment(
                &mut line,
                &format!("categories {}", ids.join(",")),
                PLAIN,
                false,
            );
        }
        if let Some(indexers) = listing.matched_indexers {
            segment(&mut line, "indexers ", PLAIN, false);
            let names: Vec<_> = indexers.iter().map(|i| i.name.as_str()).collect();
            line.push(
                &format!("“{}”", ellipsize(&terminal_text(&names.join(", ")), 80)),
                CYAN,
            );
        }
        if let Some(library) = listing.library.describe() {
            segment(&mut line, &library, PLAIN, false);
        }
        console.print(buf, &line);
    }

    /// Re-list the candidates compactly before a re-prompt, since the table
    /// has usually scrolled away by then.
    pub fn render_selection_list(&self, rows: &[DisplayRow<'_>]) -> io::Result<()> {
        let console = &self.out_console;
        let mut buf = String::new();
        console.blank(&mut buf);
        let width = console.width();
        for (index, row) in rows.iter().enumerate() {
            let release = row.release;
            // The tail is sized per row so the title keeps every cell the
            // line can spare; the indexer cap keeps long names from wrapping.
            let mut tail = Text::styled(" · ", DIM);
            tail.push(&human_size(release.size_bytes.as_ref()), CYAN);
            tail.push(" · ", DIM);
            match (release.protocol, release.seeders.as_ref()) {
                (ReleaseProtocol::Torrent, Some(seeders)) => {
                    tail.push(&format!("{} seeds", grouped(seeders)), seed_style(seeders));
                }
                _ => {
                    tail.extend(&protocol_text(release.protocol));
                }
            }
            tail.push(" · ", DIM);
            tail.push(&ellipsize(&terminal_text(&release.indexer), 22), DIM);
            let budget = (width as i64 - 5 - tail.cells() as i64).max(16) as usize;
            let mut line = Text::styled(&format!("{:>3}  ", index + 1), DIM);
            line.push(
                &ellipsize_middle(&terminal_text(&release.title), budget),
                PLAIN,
            );
            line.extend(&tail);
            console.print(&mut buf, &line);
        }
        self.write_out(&buf)
    }

    /// Ask which rows to grab; `None` when the user leaves.
    pub fn ask_selection(&self, count: usize) -> io::Result<Option<String>> {
        self.write_out("\n")?;
        let mut prompt = Text::styled("Select releases to grab", BOLD);
        prompt.push(
            &format!(" (1-{count}, ranges or 'all'; Enter or q exits): "),
            DIM,
        );
        let Some(answer) = self.read_line(&prompt)? else {
            return Ok(None);
        };
        let answer = answer.trim();
        if answer.is_empty() || ["q", "quit", "exit"].contains(&casefold(answer).as_str()) {
            return Ok(None);
        }
        Ok(Some(answer.to_owned()))
    }

    pub fn invalid_selection(&self, message: &str) -> io::Result<()> {
        let mut text = Text::styled("Invalid selection: ", BOLD_YELLOW);
        text.push(&terminal_text(message), PLAIN);
        let mut buf = String::new();
        self.out_console.print(&mut buf, &text);
        self.write_out(&buf)
    }

    /// The picks about to be sent; `picks` index into `rows`.
    pub fn render_confirmation(&self, rows: &[DisplayRow<'_>], picks: &[usize]) -> io::Result<()> {
        let console = &self.out_console;
        let mut buf = String::new();
        console.blank(&mut buf);
        let mut heading = Text::styled("Ready to grab ", BOLD);
        heading.push(&picks.len().to_string(), BOLD_CYAN);
        heading.push(
            &format!(" release{}", if picks.len() == 1 { "" } else { "s" }),
            BOLD,
        );
        console.print(&mut buf, &heading);

        let now = Utc::now();
        let mut body = Vec::new();
        for &index in picks {
            let Some(row) = rows.get(index) else { continue };
            let release = row.release;
            let title = Text::styled(
                &ellipsize_middle(&terminal_text(&release.title), MAX_TITLE_LEN),
                BOLD,
            );
            let mut details = Text::default();
            match (release.protocol, release.seeders.as_ref()) {
                (ReleaseProtocol::Torrent, None) => details.push("? seeds", YELLOW),
                (ReleaseProtocol::Torrent, Some(seeders)) => {
                    details.push(&format!("{} seeds", grouped(seeders)), GREEN)
                }
                (ReleaseProtocol::Usenet, _) => details.push("usenet", MAGENTA),
                (ReleaseProtocol::Unknown, _) => details.push("unknown protocol", YELLOW),
            };
            details.push(" · ", DIM);
            details.push(&human_size(release.size_bytes.as_ref()), CYAN);
            details.push(" · ", DIM);
            details.push(&human_age(release.published, now), PLAIN);
            details.push(" · ", DIM);
            details.push(&terminal_text(&release.indexer), DIM);
            if let Some(hash) = release.info_hash.as_deref() {
                let prefix: String = hash.chars().take(12).collect();
                details.push(" · hash ", DIM);
                details.push(&terminal_text(&prefix), DIM);
            }
            if let Some(library_match) = &row.library_match {
                details.push(" · in library: ", BOLD_YELLOW);
                details.push(&terminal_text(library_match), YELLOW);
            }
            body.push(vec![
                vec![Text::styled(&(index + 1).to_string(), BOLD_CYAN)],
                vec![title, details],
            ]);
        }
        let grid = Table {
            columns: vec![
                Column::fixed("", 4, Justify::Right),
                Column {
                    ratio: Some(1),
                    no_wrap: false,
                    ..Column::new("")
                },
            ],
            rows: body,
            header: false,
            collapse_padding: true,
        };
        for line in grid.render(console.width()) {
            console.print_line(&mut buf, &line);
        }
        console.blank(&mut buf);
        let picked: Vec<&Release> = picks
            .iter()
            .filter_map(|&index| rows.get(index).map(|row| row.release))
            .collect();
        console.print(&mut buf, &Text::styled(&confirmation_summary(&picked), DIM));
        self.write_out(&buf)
    }

    pub fn confirm(&self) -> io::Result<ConfirmationAction> {
        if !self.can_prompt() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "interactive selection requires stdin and stdout terminals",
            ));
        }
        loop {
            let mut prompt = Text::styled("Proceed?", BOLD);
            prompt.push(" [y]es / [e]dit / [n]o: ", DIM);
            let Some(answer) = self.read_line(&prompt)? else {
                return Ok(ConfirmationAction::Cancel);
            };
            match casefold(answer.trim()).as_str() {
                "y" | "yes" => return Ok(ConfirmationAction::Proceed),
                "e" | "edit" | "change" => return Ok(ConfirmationAction::Edit),
                "n" | "no" | "q" | "quit" | "cancel" | "" => {
                    return Ok(ConfirmationAction::Cancel);
                }
                _ => {
                    let mut buf = String::new();
                    self.out_console.print(
                        &mut buf,
                        &Text::styled("Enter y to proceed, e to edit, or n to cancel.", YELLOW),
                    );
                    self.write_out(&buf)?;
                }
            }
        }
    }

    /// One edited line; `None` at end of input. Ctrl-C surfaces as
    /// `io::ErrorKind::Interrupted`.
    fn read_line(&self, prompt: &Text) -> io::Result<Option<String>> {
        let prompt = self.out_console.ansi.render(prompt);
        let mut out = lock(&self.out);
        input::read_line(&mut **out, &prompt, &self.editing)
    }

    pub fn cancelled(&self) -> io::Result<()> {
        let mut buf = String::new();
        self.out_console
            .print(&mut buf, &Text::styled("Cancelled.", YELLOW));
        self.write_out(&buf)
    }

    pub fn grab_succeeded(&self, position: usize, release: &Release) -> io::Result<()> {
        let mut text = Text::styled("✓ ", BOLD_GREEN);
        text.push(&format!("{position}. "), BOLD_CYAN);
        text.push(
            &ellipsize(&terminal_text(&release.title), MAX_TITLE_LEN),
            PLAIN,
        );
        let mut buf = String::new();
        self.out_console.print(&mut buf, &text);
        self.write_out(&buf)
    }

    pub fn grab_failed(&self, position: usize, release: &Release, message: &str) -> io::Result<()> {
        let mut text = Text::styled("✗ ", BOLD_RED);
        text.push(&format!("{position}. "), BOLD_CYAN);
        text.push(
            &ellipsize(&terminal_text(&release.title), MAX_TITLE_LEN),
            PLAIN,
        );
        let mut detail = Text::styled("  ", PLAIN);
        detail.push(&terminal_text(message), RED);
        let mut buf = String::new();
        self.err_console.print(&mut buf, &text);
        self.err_console.print(&mut buf, &detail);
        self.write_err(&buf)
    }

    pub fn final_summary(&self, summary: &GrabSummary) -> io::Result<()> {
        let style = if summary.complete() {
            BOLD_GREEN
        } else {
            BOLD_YELLOW
        };
        let rest = Style {
            fg: Some(Fg::Default),
            ..style
        };
        let mut text = Text::styled(&format!("{} handed to Prowlarr", summary.succeeded), style);
        text.push(&format!(" · {} skipped", summary.skipped), rest);
        text.push(&format!(" · {} failed", summary.failed()), rest);
        if summary.shared > 0 {
            text.push(
                &format!(" · {}", shared_target_omissions(summary.shared)),
                rest,
            );
        }
        let mut buf = String::new();
        self.out_console.blank(&mut buf);
        self.out_console.print(&mut buf, &text);
        self.write_out(&buf)
    }
}

impl Activity<'_> {
    fn text(self) -> Text {
        match self {
            Self::Searching(query) => {
                let mut text = Text::styled("Searching Prowlarr for ", DIM);
                text.push(&format!("“{}”", ellipsize(&terminal_text(query), 80)), CYAN);
                text.push("…", DIM);
                text
            }
            Self::Browsing => Text::styled("Browsing recent Prowlarr releases…", DIM),
            Self::ResolvingIndexers(needle) => {
                let mut text = Text::styled("Matching indexers against ", DIM);
                text.push(
                    &format!("“{}”", ellipsize(&terminal_text(needle), 60)),
                    CYAN,
                );
                text.push("…", DIM);
                text
            }
            Self::Grabbing(position) => {
                let mut text = Text::styled("Sending result ", DIM);
                text.push(&position.to_string(), BOLD_CYAN);
                text.push(" to Prowlarr…", DIM);
                text
            }
        }
    }
}

fn seed_style(seeders: &Magnitude) -> Style {
    match seed_tier(seeders) {
        SeedTier::Strong => BOLD_GREEN,
        SeedTier::Healthy => GREEN,
        SeedTier::Weak => YELLOW,
    }
}

fn protocol_text(protocol: ReleaseProtocol) -> Text {
    let style = match protocol {
        ReleaseProtocol::Torrent => CYAN,
        ReleaseProtocol::Usenet => MAGENTA,
        ReleaseProtocol::Unknown => YELLOW,
    };
    Text::styled(protocol.as_str(), style)
}

// ── Styled text ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fg {
    Red,
    Green,
    Yellow,
    Magenta,
    Cyan,
    Default,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    dim: bool,
    fg: Option<Fg>,
}

const PLAIN: Style = Style {
    bold: false,
    dim: false,
    fg: None,
};
const BOLD: Style = Style {
    bold: true,
    ..PLAIN
};
const DIM: Style = Style { dim: true, ..PLAIN };
const fn color(fg: Fg) -> Style {
    Style {
        fg: Some(fg),
        ..PLAIN
    }
}
const fn bold(fg: Fg) -> Style {
    Style {
        bold: true,
        fg: Some(fg),
        ..PLAIN
    }
}
const RED: Style = color(Fg::Red);
const GREEN: Style = color(Fg::Green);
const YELLOW: Style = color(Fg::Yellow);
const MAGENTA: Style = color(Fg::Magenta);
const CYAN: Style = color(Fg::Cyan);
const BOLD_RED: Style = bold(Fg::Red);
const BOLD_GREEN: Style = bold(Fg::Green);
const BOLD_YELLOW: Style = bold(Fg::Yellow);
const BOLD_CYAN: Style = bold(Fg::Cyan);

impl Style {
    /// Layer `self` over `base`: set attributes and a set color win.
    fn over(self, base: Style) -> Style {
        Style {
            bold: self.bold || base.bold,
            dim: self.dim || base.dim,
            fg: self.fg.or(base.fg),
        }
    }

    fn sgr(self, colors: bool) -> String {
        let mut codes = Vec::new();
        if self.bold {
            codes.push("1");
        }
        if self.dim {
            codes.push("2");
        }
        if colors && let Some(fg) = self.fg {
            codes.push(match fg {
                Fg::Red => "31",
                Fg::Green => "32",
                Fg::Yellow => "33",
                Fg::Magenta => "35",
                Fg::Cyan => "36",
                Fg::Default => "39",
            });
        }
        codes.join(";")
    }
}

/// How much styling a stream receives: none (pipes, dumb terminals),
/// attributes only (`NO_COLOR`), or attributes and colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ansi {
    Off,
    Attributes,
    Full,
}

impl Ansi {
    fn render(self, text: &Text) -> String {
        let mut out = String::new();
        let mut chars = text.0.iter().peekable();
        while let Some(&(c, style)) = chars.next() {
            let mut run = String::from(c);
            while let Some(&&(next, _)) = chars.peek().filter(|(_, s)| *s == style) {
                run.push(next);
                chars.next();
            }
            let codes = match self {
                Ansi::Off => String::new(),
                Ansi::Attributes => style.sgr(false),
                Ansi::Full => style.sgr(true),
            };
            if codes.is_empty() {
                out.push_str(&run);
            } else {
                out.push_str(&format!("\x1b[{codes}m{run}\x1b[0m"));
            }
        }
        out
    }
}

/// Characters with their resolved styles, plus the text's own base style,
/// which (as with Rich's `Text(..., style=...)`) underlies everything later
/// appended to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Text(Vec<(char, Style)>, Style);

impl Text {
    fn styled(s: &str, style: Style) -> Self {
        Self(s.chars().map(|c| (c, style)).collect(), style)
    }

    fn push(&mut self, s: &str, style: Style) -> &mut Self {
        let style = style.over(self.1);
        self.0.extend(s.chars().map(|c| (c, style)));
        self
    }

    fn extend(&mut self, other: &Text) -> &mut Self {
        let base = self.1;
        self.0
            .extend(other.0.iter().map(|&(c, style)| (c, style.over(base))));
        self
    }

    fn plain(&self) -> String {
        self.0.iter().map(|&(c, _)| c).collect()
    }

    fn cells(&self) -> usize {
        measure_cells(self.0.iter().map(|&(c, _)| c))
    }

    fn with_base(mut self, base: Style) -> Self {
        for (_, style) in &mut self.0 {
            *style = style.over(base);
        }
        self
    }

    fn spaces(count: usize) -> Self {
        Self(vec![(' ', PLAIN); count], PLAIN)
    }

    /// Strip up to `excess` trailing whitespace characters once the text is
    /// more than `size` characters long.
    fn rstrip_end(&mut self, size: usize) {
        let length = self.0.len();
        if length > size {
            let trailing = self
                .0
                .iter()
                .rev()
                .take_while(|(c, _)| c.is_whitespace())
                .count();
            self.0.truncate(length - trailing.min(length - size));
        }
    }

    fn rstrip(&mut self) {
        while self.0.last().is_some_and(|(c, _)| c.is_whitespace()) {
            self.0.pop();
        }
    }
}

/// Fit to exactly `total` cells: crop (a straddling wide character becomes a
/// space) or pad with spaces.
fn set_cell_size(text: &Text, total: isize) -> Text {
    if total <= 0 {
        return Text::default();
    }
    let total = total as usize;
    let measured = text.cells();
    if measured <= total {
        let mut out = text.clone();
        out.0
            .extend(std::iter::repeat_n((' ', PLAIN), total - measured));
        return out;
    }
    let mut used = 0;
    let mut end = 0;
    for (next, cells) in cell_spans(text.0.iter().map(|&(c, _)| c)) {
        if used + cells > total {
            break;
        }
        used += cells;
        end = next;
    }
    let mut out = Text(text.0[..end].to_vec(), text.1);
    if used < total {
        let style = text.0.get(end).map_or(PLAIN, |&(_, style)| style);
        out.0
            .extend(std::iter::repeat_n((' ', style), total - used));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Justify {
    Default,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overflow {
    Fold,
    Ellipsis,
}

fn truncate(text: &mut Text, width: isize, overflow: Overflow, pad: bool) {
    let length = text.cells() as isize;
    if length > width {
        *text = match overflow {
            Overflow::Ellipsis => {
                let style = text.0.last().map_or(PLAIN, |&(_, s)| s);
                let mut cut = set_cell_size(text, width - 1);
                cut.0.push(('…', style));
                cut
            }
            Overflow::Fold => set_cell_size(text, width),
        };
    }
    if pad && length < width {
        text.0
            .extend(std::iter::repeat_n((' ', PLAIN), (width - length) as usize));
    }
}

/// Rich's `divide_line`: character offsets at which to break `chars` so each
/// line fits `width`. Textual's `Content.wrap` wraps with it too.
pub(crate) fn divide_line(chars: &[char], width: isize, fold: bool) -> Vec<usize> {
    let mut breaks = Vec::new();
    let mut offset: isize = 0;
    let mut position = 0;
    let cells = |s: &[char]| measure_cells(s.iter().copied()) as isize;
    while position < chars.len() {
        let mut start = position;
        let mut end = position;
        while end < chars.len() && chars[end].is_whitespace() {
            end += 1;
        }
        if end == chars.len() {
            break;
        }
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        let stem = end;
        while end < chars.len() && chars[end].is_whitespace() {
            end += 1;
        }
        position = end;
        let word = &chars[start..end];
        let word_length = cells(&chars[start..stem]);
        if width - offset >= word_length {
            offset += cells(word);
        } else if word_length > width {
            if fold {
                let folded = chop_cells(word, width.max(1) as usize);
                let last = folded.len().saturating_sub(1);
                for (index, line) in folded.iter().enumerate() {
                    if start > 0 {
                        breaks.push(start);
                    }
                    if index == last {
                        offset = cells(line);
                    } else {
                        start += line.len();
                    }
                }
            } else {
                if start > 0 {
                    breaks.push(start);
                }
                offset = cells(word);
            }
        } else if offset > 0 && start > 0 {
            breaks.push(start);
            offset = cells(word);
        }
    }
    breaks
}

fn chop_cells(word: &[char], width: usize) -> Vec<&[char]> {
    let mut lines = Vec::new();
    let (mut start, mut used) = (0, 0);
    let mut index = 0;
    for (end, cells) in cell_spans(word.iter().copied()) {
        if used + cells > width {
            lines.push(&word[start..index]);
            start = index;
            used = 0;
        }
        used += cells;
        index = end;
    }
    if used != 0 {
        lines.push(&word[start..]);
    }
    lines
}

fn wrap(
    text: &Text,
    width: isize,
    justify: Justify,
    overflow: Overflow,
    no_wrap: bool,
) -> Vec<Text> {
    let mut lines = if no_wrap {
        vec![text.clone()]
    } else {
        let chars: Vec<char> = text.0.iter().map(|&(c, _)| c).collect();
        let mut lines = Vec::new();
        let mut start = 0;
        for end in divide_line(&chars, width, overflow == Overflow::Fold)
            .into_iter()
            .chain([chars.len()])
        {
            let mut line = Text(text.0[start..end].to_vec(), text.1);
            line.rstrip_end(width.max(0) as usize);
            lines.push(line);
            start = end;
        }
        lines
    };
    for line in &mut lines {
        match justify {
            Justify::Default => {}
            Justify::Left => truncate(line, width, overflow, true),
            Justify::Center => {
                line.rstrip();
                truncate(line, width, overflow, false);
                let spare = (width - line.cells() as isize).max(0) as usize;
                let mut padded = Text::spaces(spare / 2);
                padded.extend(line);
                padded.0.extend(Text::spaces(spare - spare / 2).0);
                *line = padded;
            }
            Justify::Right => {
                line.rstrip();
                truncate(line, width, overflow, false);
                let spare = (width - line.cells() as isize).max(0) as usize;
                let mut padded = Text::spaces(spare);
                padded.extend(line);
                *line = padded;
            }
        }
        truncate(line, width, overflow, false);
    }
    lines
}

/// One output stream's width and styling.
struct Console {
    /// A pinned width; `None` asks the terminal each time.
    fixed: Mutex<Option<usize>>,
    probe: Option<ColumnsProbe>,
    ansi: Ansi,
}

impl Console {
    fn width(&self) -> usize {
        let width = match *lock(&self.fixed) {
            Some(width) => width,
            None => self
                .probe
                .as_ref()
                .and_then(|probe| probe())
                .filter(|&columns| columns > 0)
                .unwrap_or(80),
        };
        width.min(MAX_CONSOLE_WIDTH)
    }

    fn set_width(&self, width: usize) {
        *lock(&self.fixed) = Some(width);
    }

    fn blank(&self, buf: &mut String) {
        buf.push('\n');
    }

    /// Word-wrap at the console width.
    fn print(&self, buf: &mut String, text: &Text) {
        for line in wrap(
            text,
            self.width() as isize,
            Justify::Default,
            Overflow::Fold,
            false,
        ) {
            self.print_line(buf, &line);
        }
    }

    /// Cut at the console width instead of wrapping.
    fn print_no_wrap(&self, buf: &mut String, text: &Text) {
        for line in wrap(
            text,
            self.width() as isize,
            Justify::Default,
            Overflow::Fold,
            true,
        ) {
            self.print_line(buf, &line);
        }
    }

    /// A pre-laid line, cropped (never padded) to the console width.
    fn print_line(&self, buf: &mut String, line: &Text) {
        let width = self.width();
        let line = if line.cells() > width {
            set_cell_size(line, width as isize)
        } else {
            line.clone()
        };
        buf.push_str(&self.ansi.render(&line));
        buf.push('\n');
    }
}

// ── Tables ───────────────────────────────────────────────────────────────

/// A column of a borderless table: cells are padded one space each side,
/// except at the table's outer edges.
struct Column {
    header: &'static str,
    justify: Justify,
    width: Option<usize>,
    ratio: Option<usize>,
    min_width: Option<usize>,
    max_width: Option<usize>,
    no_wrap: bool,
    style: Style,
}

impl Column {
    fn new(header: &'static str) -> Self {
        Self {
            header,
            justify: Justify::Left,
            width: None,
            ratio: None,
            min_width: None,
            max_width: None,
            no_wrap: true,
            style: PLAIN,
        }
    }

    fn fixed(header: &'static str, width: usize, justify: Justify) -> Self {
        Self {
            justify,
            width: Some(width),
            ..Self::new(header)
        }
    }

    fn style(self, style: Style) -> Self {
        Self { style, ..self }
    }
}

#[derive(Debug, Clone, Copy)]
struct Measure {
    min: i64,
    max: i64,
}

impl Measure {
    fn with_maximum(self, width: i64) -> Self {
        Self {
            min: self.min.min(width),
            max: self.max.min(width),
        }
    }
    fn with_minimum(self, width: i64) -> Self {
        Self {
            min: self.min.max(width),
            max: self.max.max(width),
        }
    }
    fn normalize(self) -> Self {
        let min = self.min.max(0).min(self.max);
        Self {
            min: min.max(0),
            max: min.max(self.max).max(0),
        }
    }
}

/// Lines of styled cells: either a headed table separated by single-space
/// dividers with a rule under the header (`header`), or a grid whose
/// adjacent paddings collapse into one space (`collapse_padding`).
struct Table {
    columns: Vec<Column>,
    /// Row → column → stacked lines of that cell.
    rows: Vec<Vec<Vec<Text>>>,
    header: bool,
    collapse_padding: bool,
}

impl Table {
    fn last(&self) -> usize {
        self.columns.len() - 1
    }

    /// Horizontal padding (left, right) of a cell in `column`.
    fn cell_padding(&self, column: usize) -> (i64, i64) {
        let mut left = if self.collapse_padding && column > 0 {
            0
        } else {
            1
        };
        let mut right = 1;
        if column == 0 {
            left = 0;
        }
        if column == self.last() {
            right = 0;
        }
        (left, right)
    }

    fn padding_width(&self, column: usize) -> i64 {
        let (mut left, mut right) = if self.collapse_padding {
            (0, 1)
        } else {
            (1, 1)
        };
        if column == 0 {
            left = 0;
        }
        if column == self.last() {
            right = 0;
        }
        left + right
    }

    fn extra_width(&self) -> i64 {
        if self.header {
            self.columns.len() as i64 - 1
        } else {
            0
        }
    }

    fn cells(&self, column: usize) -> Vec<Vec<Text>> {
        let mut cells = Vec::new();
        if self.header {
            cells.push(vec![Text::styled(self.columns[column].header, BOLD)]);
        }
        cells.extend(self.rows.iter().map(|row| row[column].clone()));
        cells
    }

    fn measure_text(text: &Text, max_width: i64) -> Measure {
        if max_width < 1 {
            return Measure { min: 0, max: 0 };
        }
        let plain = text.plain();
        let max = cell_len(&plain) as i64;
        let min = plain
            .split_whitespace()
            .map(|word| cell_len(word) as i64)
            .max()
            .unwrap_or(max);
        let measure = Measure { min, max }.normalize().with_maximum(max_width);
        if measure.max < 1 {
            return Measure { min: 0, max: 0 };
        }
        measure.normalize()
    }

    fn measure_column(&self, column: usize, max_width: i64) -> Measure {
        if max_width < 1 {
            return Measure { min: 0, max: 0 };
        }
        let spec = &self.columns[column];
        let padding_width = self.padding_width(column);
        if let Some(width) = spec.width {
            let width = width as i64 + padding_width;
            return Measure {
                min: width,
                max: width,
            }
            .with_maximum(max_width);
        }
        let (left, right) = self.cell_padding(column);
        let extra = left + right;
        let measures: Vec<Measure> = self
            .cells(column)
            .iter()
            .map(|lines| {
                let padded = if max_width - extra < 1 {
                    Measure {
                        min: max_width,
                        max: max_width,
                    }
                } else {
                    let inner = lines.iter().fold(Measure { min: 0, max: 0 }, |acc, line| {
                        let m = Self::measure_text(line, max_width - extra);
                        Measure {
                            min: acc.min.max(m.min),
                            max: acc.max.max(m.max),
                        }
                    });
                    Measure {
                        min: inner.min + extra,
                        max: inner.max + extra,
                    }
                    .with_maximum(max_width)
                };
                let padded = padded.normalize().with_maximum(max_width);
                if padded.max < 1 {
                    Measure { min: 0, max: 0 }
                } else {
                    padded.normalize()
                }
            })
            .collect();
        let mut measure = Measure {
            min: measures.iter().map(|m| m.min).max().unwrap_or(1),
            max: measures.iter().map(|m| m.max).max().unwrap_or(max_width),
        }
        .with_maximum(max_width);
        if let Some(min_width) = spec.min_width {
            measure = measure.with_minimum(min_width as i64 + padding_width);
        }
        if let Some(column_max) = spec.max_width {
            measure = measure.with_maximum(column_max as i64 + padding_width);
        }
        measure
    }

    /// Column widths including padding, excluding dividers; the table always
    /// expands to `max_width`.
    fn widths(&self, max_width: i64) -> Vec<i64> {
        let measures: Vec<Measure> = (0..self.columns.len())
            .map(|column| self.measure_column(column, max_width))
            .collect();
        let mut widths: Vec<i64> = measures
            .iter()
            .map(|m| if m.max == 0 { 1 } else { m.max })
            .collect();
        let ratios: Vec<i64> = self
            .columns
            .iter()
            .filter_map(|c| c.ratio.map(|r| r as i64))
            .collect();
        if ratios.iter().any(|&r| r > 0) {
            let fixed: Vec<i64> = self
                .columns
                .iter()
                .zip(&measures)
                .map(|(c, m)| if c.ratio.is_some() { 0 } else { m.max })
                .collect();
            let minimums: Vec<i64> = (0..self.columns.len())
                .filter(|&i| self.columns[i].ratio.is_some())
                .map(|i| self.columns[i].width.unwrap_or(1) as i64 + self.padding_width(i))
                .collect();
            let flexible = max_width - fixed.iter().sum::<i64>();
            let mut shares = ratio_distribute(flexible, &ratios, Some(&minimums)).into_iter();
            for (index, column) in self.columns.iter().enumerate() {
                if column.ratio.is_some() {
                    widths[index] = fixed[index] + shares.next().unwrap_or(0);
                }
            }
        }
        let mut table_width: i64 = widths.iter().sum();
        if table_width > max_width {
            // Every cell is unwrappable here, so shrink all columns evenly.
            let excess = table_width - max_width;
            widths = ratio_reduce(excess, &vec![1; widths.len()], &widths.clone(), &widths);
            table_width = widths.iter().sum();
            widths = widths
                .iter()
                .enumerate()
                .map(|(column, &width)| self.measure_column(column, width).max)
                .collect();
        }
        if table_width < max_width {
            let pads = ratio_distribute(max_width - table_width, &widths, None);
            widths = widths.iter().zip(pads).map(|(w, p)| w + p).collect();
        }
        widths
    }

    fn render(&self, console_width: usize) -> Vec<Text> {
        let widths = self.widths(console_width as i64 - self.extra_width());
        let mut lines = Vec::new();
        let header = self.header.then(|| {
            self.columns
                .iter()
                .map(|c| vec![Text::styled(c.header, BOLD)])
                .collect::<Vec<_>>()
        });
        for (row_index, row) in header.iter().chain(&self.rows).enumerate() {
            let is_header = self.header && row_index == 0;
            let cells: Vec<Vec<Text>> = row
                .iter()
                .enumerate()
                .map(|(column, lines)| {
                    let style = if is_header {
                        PLAIN
                    } else {
                        self.columns[column].style
                    };
                    self.render_cell(column, widths[column], lines, style)
                })
                .collect();
            let height = cells.iter().map(Vec::len).max().unwrap_or(1);
            for line_no in 0..height {
                let mut line = Text::default();
                for (column, cell) in cells.iter().enumerate() {
                    if column > 0 && self.header {
                        line.push(" ", PLAIN);
                    }
                    match cell.get(line_no) {
                        Some(text) => line.extend(text),
                        None => line.extend(&Text::spaces(widths[column].max(0) as usize)),
                    };
                }
                lines.push(line);
            }
            if is_header {
                let rule = widths.iter().sum::<i64>() + self.extra_width();
                lines.push(Text::styled(&"─".repeat(rule.max(0) as usize), PLAIN));
            }
        }
        lines
    }

    fn render_cell(&self, column: usize, width: i64, lines: &[Text], style: Style) -> Vec<Text> {
        let spec = &self.columns[column];
        let (left, right) = self.cell_padding(column);
        let content = width - left - right;
        let mut rendered = Vec::new();
        for text in lines {
            let wrapped = if content > 0 {
                wrap(
                    &text.clone().with_base(style),
                    content as isize,
                    spec.justify,
                    Overflow::Ellipsis,
                    spec.no_wrap,
                )
            } else {
                vec![Text::default()]
            };
            for line in wrapped {
                let mut cell = Text::spaces(left as usize);
                cell.extend(&set_cell_size(&line, content.max(0) as isize));
                cell.extend(&Text::spaces(right as usize));
                rendered.push(set_cell_size(&cell, width as isize));
            }
        }
        rendered
    }
}

/// Split `total` by `ratios`, rounding each share up, never below its minimum.
fn ratio_distribute(total: i64, ratios: &[i64], minimums: Option<&[i64]>) -> Vec<i64> {
    let ratios: Vec<i64> = match minimums {
        Some(minimums) => ratios
            .iter()
            .zip(minimums)
            .map(|(&r, &m)| if m != 0 { r } else { 0 })
            .collect(),
        None => ratios.to_vec(),
    };
    let mut total_ratio: i64 = ratios.iter().sum();
    let mut remaining = total;
    let mut shares = Vec::with_capacity(ratios.len());
    for (index, &ratio) in ratios.iter().enumerate() {
        let minimum = minimums.map_or(0, |m| m[index]);
        let share = if total_ratio > 0 {
            let numerator = ratio * remaining;
            minimum.max(-(-numerator).div_euclid(total_ratio))
        } else {
            remaining
        };
        shares.push(share);
        total_ratio -= ratio;
        remaining -= share;
    }
    shares
}

/// Take `total` away from `values` by `ratios`, each at most its maximum,
/// rounding shares half to even.
fn ratio_reduce(total: i64, ratios: &[i64], maximums: &[i64], values: &[i64]) -> Vec<i64> {
    let ratios: Vec<i64> = ratios
        .iter()
        .zip(maximums)
        .map(|(&r, &m)| if m != 0 { r } else { 0 })
        .collect();
    let mut total_ratio: i64 = ratios.iter().sum();
    if total_ratio == 0 {
        return values.to_vec();
    }
    let mut remaining = total;
    let mut result = Vec::with_capacity(values.len());
    for ((&ratio, &maximum), &value) in ratios.iter().zip(maximums).zip(values) {
        if ratio != 0 && total_ratio > 0 {
            let numerator = ratio * remaining;
            let floor = numerator.div_euclid(total_ratio);
            let twice = 2 * numerator.rem_euclid(total_ratio);
            let rounded =
                floor + i64::from(twice > total_ratio || (twice == total_ratio && floor % 2 != 0));
            let share = maximum.min(rounded);
            result.push(value - share);
            remaining -= share;
            total_ratio -= ratio;
        } else {
            result.push(value);
        }
    }
    result
}
