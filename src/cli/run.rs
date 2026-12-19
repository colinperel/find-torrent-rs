use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

use crate::airdates::{
    AirdatesError, ShowSchedule, fetch_optional_schedule, local_today, lookup_show,
};
use crate::client::{ProviderFailure, ProwlarrClient, SearchRequest, TargetError};
use crate::config::{HostDefaults, default_config_path, init_config_file, load_settings};
use crate::formatting::{
    confirmation_size_fits, human_size_fits, shared_target_note, terminal_lines, terminal_text,
};
use crate::library::{LibraryScan, scan_libraries};
use crate::models::{
    GrabPlan, GrabSummary, IndexerRef, Release, Settings, invalid_rows_note, plan_grabs,
};
use crate::results::{LaunchFilters, Overlays, filter_results, suspicion};
use crate::terminal::{
    Activity, ConfirmationAction, DisplayRow, Listing, TerminalUi, displayed_seed_floor,
};
use crate::titles::{Kind, release_kind, release_languages};

use super::args::{Arguments, parse_args, parse_selection};

#[derive(Debug)]
enum Failure {
    Usage(String),
    Operational(String),
    Io(io::Error),
}
impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<TargetError> for Failure {
    fn from(e: TargetError) -> Self {
        match e {
            TargetError::Usage(msg) => Self::Usage(msg),
            TargetError::Prowlarr(msg) => Self::Operational(msg),
        }
    }
}
type Result<T> = std::result::Result<T, Failure>;

/// Run the CLI with explicit host defaults. argv includes the program name.
/// Help and version need neither settings, a terminal, nor an async runtime.
pub fn entrypoint<I, T>(argv: I, host: &HostDefaults) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    match command(argv) {
        Ok(args) => run_command(args, host),
        Err(code) => code,
    }
}

/// Parse once, emitting help/version or a safe usage error. The binary uses
/// the parsed frontend to select its terminal owner before starting workers.
pub fn command<I, T>(argv: I) -> std::result::Result<Arguments, u8>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    parse_args(argv).map_err(|error| {
        if error.use_stderr() {
            let msg = terminal_lines(&error.to_string()).join("\n");
            let _ = writeln!(io::stderr().lock(), "{msg}");
            return 2;
        }
        // Help and version contain only static text and a sanitized config path.
        // Leave clap’s indentation and column alignment intact.
        let _ = write!(io::stdout().lock(), "{error}");
        0
    })
}

pub fn run_command(args: Arguments, host: &HostDefaults) -> u8 {
    let ui = TerminalUi::new(args.no_color, args.json_output);
    if args.init_config {
        return run_init_config(&ui);
    }
    if args.wants_grab() && !args.assume_yes && !ui.can_prompt() {
        let _ = ui.error(concat!(
            "refusing to grab without an interactive terminal; ",
            "pass --yes with --grab or --grab-top if you mean it",
        ));
        return 2;
    }
    let settings = match load_settings(args.remote, host) {
        Ok(settings) => settings,
        Err(error) => {
            let _ = ui.error(&error.to_string());
            return 2;
        }
    };
    let launch = args.resolve_filters(&settings.defaults);
    if args.tui && !ui.is_interactive() {
        let _ = ui.error(concat!(
            "--tui needs an interactive terminal on stdin and stdout; ",
            "use --list-only or --json for piped output",
        ));
        return 2;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            let _ = ui.error("cannot start the async runtime");
            return 1;
        }
    };
    let runtime = BackgroundShutdown(Some(runtime));
    let outcome = runtime.block_on(async {
        if args.doctor {
            return run_doctor(&args, settings, &ui).await;
        }
        if args.tui {
            use crate::tui::{app, links::LinkSession};
            let launch = app::Launch {
                query: args.query.clone(),
                browse: args.browse,
                indexer: args.indexer.clone(),
                limit: args.limit.clone(),
                show: args.show.clone(),
                filters: launch,
                kind_explicit: args.kind.is_some(),
                no_color: ui.no_color(),
            };
            let app = app::App::new(launch, settings, LinkSession::from_env(), runtime.handle())
                .map_err(Failure::Usage)?;
            return Ok(app::run(app).await?);
        }
        run(&args, &launch, settings, &ui).await
    });
    drop(runtime);
    match outcome {
        Ok(code) => code,
        Err(Failure::Usage(msg)) => {
            let _ = ui.error(&msg);
            2
        }
        Err(Failure::Operational(msg)) => {
            let _ = ui.error(&msg);
            1
        }
        Err(Failure::Io(e)) if e.kind() == io::ErrorKind::BrokenPipe => {
            if args.wants_grab() {
                141
            } else {
                0
            }
        }
        Err(Failure::Io(e)) if e.kind() == io::ErrorKind::Interrupted => {
            let _ = writeln!(io::stderr().lock(), "\nAborted.");
            130
        }
        Err(Failure::Io(_)) => {
            let _ = ui.error("terminal input or output failed");
            1
        }
    }
}

/// Shuts the Tokio runtime down without waiting on abandoned blocking work
/// (such as reqwest's `spawn_blocking` GAI resolver after a dropped or timed-out
/// optional lookup, or a stalled library scan). Required work (grabs, history flush) is
/// awaited inside `block_on` before drop.
struct BackgroundShutdown(Option<tokio::runtime::Runtime>);

impl BackgroundShutdown {
    fn handle(&self) -> tokio::runtime::Handle {
        self.0
            .as_ref()
            .expect("runtime present until drop")
            .handle()
            .clone()
    }

    fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.0
            .as_ref()
            .expect("runtime present until drop")
            .block_on(future)
    }
}

impl Drop for BackgroundShutdown {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

const DOCTOR_DEADLINE: Duration = Duration::from_secs(5);

fn run_init_config(ui: &TerminalUi) -> u8 {
    match init_config_file() {
        Ok(path) => {
            let safe_path = terminal_text(&path.to_string_lossy());
            let message = format!(
                "Created starter config at {safe_path} (mode 0600).\n\n\
                 Next steps (choose one credential source):\n\
                 1. Environment variable: export PROWLARR_API_KEY=... (and optional PROWLARR_URL, FIND_TORRENT_MOVIES_DIR, FIND_TORRENT_TV_DIR)\n\
                 2. Prowlarr XML: export PROWLARR_CONFIG_XML=/path/to/Prowlarr/config.xml\n\
                 3. TOML config: edit {safe_path} to set api_key (keep chmod 600), optional remote_url (HTTPS with --remote), [library], and [defaults]\n\n\
                 Run `find-torrent --doctor` to verify your setup."
            );
            if ui.message(&message).is_err() {
                return 1;
            }
            0
        }
        Err(error) => {
            let _ = ui.error(&error.to_string());
            2
        }
    }
}

async fn check_root_with(
    probe: impl FnOnce() -> bool + Send + 'static,
    deadline: Duration,
) -> &'static str {
    let check = tokio::task::spawn_blocking(probe);
    match tokio::time::timeout(deadline, check).await {
        Ok(Ok(true)) => "available",
        Ok(Ok(false)) | Ok(Err(_)) => "unavailable (not a readable directory)",
        Err(_) => "timed out",
    }
}

async fn check_library_root(path: Option<PathBuf>) -> &'static str {
    let Some(path) = path else {
        return "not configured";
    };
    check_root_with(move || std::fs::read_dir(path).is_ok(), DOCTOR_DEADLINE).await
}

async fn run_doctor(args: &Arguments, settings: Settings, ui: &TerminalUi) -> Result<u8> {
    let prowlarr =
        ProwlarrClient::new(&settings.base_url, &settings.api_key).map_err(Failure::Usage)?;
    let config_present = default_config_path().ok().is_some_and(|p| p.is_file());
    let profile = if args.remote { "remote" } else { "default" };
    let scheme = settings.base_url.scheme();
    let history_status = if settings.history {
        "enabled"
    } else {
        "disabled"
    };
    let airdates_status = if settings.tvmaze_url.is_some() {
        "enabled"
    } else {
        "disabled"
    };
    let interactive = if ui.is_interactive() { "yes" } else { "no" };
    let can_prompt = if ui.can_prompt() { "yes" } else { "no" };
    let color_pref = if ui.no_color() { "disabled" } else { "enabled" };

    let (connectivity, movies_status, tv_status) = tokio::join!(
        tokio::time::timeout(
            DOCTOR_DEADLINE,
            prowlarr.enabled_indexers(Some(DOCTOR_DEADLINE))
        ),
        check_library_root(settings.movies_dir),
        check_library_root(settings.tv_dir),
    );

    let (prowlarr_status, failure) = match connectivity {
        Ok(Ok(targets)) => {
            let count = targets.rows.len();
            let noun = if count == 1 { "indexer" } else { "indexers" };
            let mut status = format!("ok ({count} usable {noun})");
            if targets.skipped != 0 {
                status.push_str(&format!(
                    "; {}",
                    invalid_rows_note("indexer", targets.skipped)
                ));
            }
            (status, None)
        }
        Ok(Err(error)) => {
            // A normal search may name the configured origin. Doctor never does.
            let msg = match error.kind {
                ProviderFailure::Authentication => {
                    "authentication failed; check the Prowlarr API key".into()
                }
                ProviderFailure::Connectivity => {
                    "cannot reach Prowlarr; check the server and URL".into()
                }
                ProviderFailure::Timeout => "Prowlarr indexer discovery timed out".into(),
                ProviderFailure::InvalidData => {
                    "Prowlarr returned invalid indexer data; check the URL base".into()
                }
                ProviderFailure::NoEnabledIndexers => "Prowlarr has no enabled indexers".into(),
                ProviderFailure::Http(code) => {
                    format!("Prowlarr returned HTTP {code} while listing indexers")
                }
            };
            (format!("failed ({msg})"), Some(msg))
        }
        Err(_) => {
            let msg = format!(
                "Prowlarr connectivity check timed out after {}s",
                DOCTOR_DEADLINE.as_secs()
            );
            (format!("failed ({msg})"), Some(msg))
        }
    };

    let report = format!(
        "config.toml: {}\n\
         target: profile={profile}, scheme={scheme}\n\
         api_key: configured\n\
         history: {history_status}\n\
         airdates: {airdates_status}\n\
         movies library: {movies_status}\n\
         tv library: {tv_status}\n\
         terminal: interactive={interactive}, prompt={can_prompt}, color_pref={color_pref}\n\
         prowlarr: {prowlarr_status}",
        if config_present { "present" } else { "absent" }
    );
    ui.message(&report)?;

    if let Some(msg) = failure {
        return Err(Failure::Operational(msg));
    }
    Ok(0)
}

struct Found {
    releases: Vec<Release>,
    matched_indexers: Option<Vec<IndexerRef>>,
    incomplete: bool,
}

async fn search(
    args: &Arguments,
    launch: &LaunchFilters,
    client: &ProwlarrClient,
    ui: &TerminalUi,
) -> Result<Found> {
    let activity = || {
        if args.browse {
            Activity::Browsing
        } else {
            Activity::Searching(&args.query)
        }
    };
    let request = SearchRequest {
        query: args.query.clone(),
        limit: args.limit.clone(),
        categories: launch.categories.clone().unwrap_or_default(),
        timeout: None,
    };
    let needle = args.indexer.as_deref();
    let session = ui
        .spin(
            needle.map_or_else(activity, Activity::ResolvingIndexers),
            crate::search::SearchSession::discover(client, needle, request, None),
        )
        .await?;
    if session.skipped_indexers() != 0 {
        ui.warning(&invalid_rows_note("indexer", session.skipped_indexers()))?;
    }
    let (targets, answers) = ui
        .spin(activity(), session.collect())
        .await
        .map_err(Failure::Operational)?;
    for answer in answers.failures() {
        if let Some(cause) = &answer.error {
            ui.warning(&format!(
                "indexer {} failed: {cause}",
                terminal_text(&answer.indexer.name)
            ))?;
        }
    }
    let skipped = answers.skipped_releases();
    if skipped != 0 {
        ui.warning(&invalid_rows_note("release", skipped))?;
    }
    Ok(Found {
        incomplete: targets.skipped != 0 || skipped != 0 || answers.failures().next().is_some(),
        releases: answers
            .answers
            .into_iter()
            .flat_map(|a| a.releases)
            .collect(),
        matched_indexers: args.indexer.is_some().then_some(targets.rows),
    })
}

type ScheduleResult = std::result::Result<Option<ShowSchedule>, AirdatesError>;

/// Run release search alongside an optional early TVmaze lookup, dropping any
/// pending enrichment immediately if the search fails.
async fn search_with_enrichment<T, F>(
    early: Option<&str>,
    search: impl Future<Output = Result<T>>,
    fetch: Option<impl FnOnce(String) -> F>,
    late_show: impl FnOnce(&T) -> Option<String>,
) -> Result<(T, ScheduleResult)>
where
    F: Future<Output = ScheduleResult>,
{
    let Some(fetch) = fetch else {
        return Ok((search.await?, Ok(None)));
    };
    if let Some(name) = early {
        // A failed lookup is not a search failure: keep the rows for review.
        return tokio::try_join!(search, async { Ok(fetch(name.to_owned()).await) });
    }
    let found = search.await?;
    // Only an exact episode-title match can turn a bare query into a TVmaze lookup.
    let schedule = match late_show(&found) {
        Some(name) => fetch(name).await,
        None => Ok(None),
    };
    Ok((found, schedule))
}

const LIBRARY_SCAN_BUDGET: Duration = Duration::from_secs(5);

/// Ownership is informational in the CLI. Bound the wait from scan launch, but
/// keep any result ready when search succeeds. Only the caller reports warnings.
async fn with_library<T>(
    scan: impl FnOnce() -> (LibraryScan, Vec<String>) + Send + 'static,
    budget: Duration,
    search: impl Future<Output = Result<T>>,
    mut warn: impl FnMut(&str) -> io::Result<()>,
) -> Result<(T, LibraryScan)> {
    let deadline = tokio::time::Instant::now() + budget;
    let scan = tokio::task::spawn_blocking(scan);
    let found = search.await?;
    // timeout_at polls the handle first, even if search outlasted the budget.
    let Ok(library) = tokio::time::timeout_at(deadline, scan).await else {
        warn("library scan timed out; ownership information unavailable")?;
        return Ok((found, LibraryScan::default()));
    };
    let (library, warnings) =
        library.map_err(|_| Failure::Operational("library scan failed".into()))?;
    for warning in warnings {
        warn(&warning)?;
    }
    Ok((found, library))
}

async fn run(
    args: &Arguments,
    launch: &LaunchFilters,
    settings: Settings,
    ui: &TerminalUi,
) -> Result<u8> {
    let prowlarr =
        ProwlarrClient::new(&settings.base_url, &settings.api_key).map_err(Failure::Usage)?;
    let roots = settings.library_roots();
    let early = lookup_show(&args.query, &[]);
    let fetch = settings.tvmaze_url.as_ref().map(|url| {
        move |name: String| async move { fetch_optional_schedule(url.as_str(), &name).await }
    });
    let searching = search_with_enrichment(
        early.as_deref(),
        search(args, launch, &prowlarr, ui),
        fetch,
        |found| lookup_show(&args.query, &found.releases),
    );
    let ((found, schedule), library) = with_library(
        move || scan_libraries(&roots),
        LIBRARY_SCAN_BUDGET,
        searching,
        |msg| ui.warning(msg),
    )
    .await?;
    let incomplete = found.incomplete || schedule.is_err();
    let schedule = match schedule {
        Ok(schedule) => schedule,
        Err(error) => {
            ui.warning(&format!(
                "TVmaze air-date check skipped: {error}; unaired episodes may be listed"
            ))?;
            None
        }
    };
    let today = local_today();
    let flags = |r: &Release| suspicion(r, schedule.as_ref(), today);
    let mut filters = launch.filters.clone();
    // JSON reveals suspect rows regardless of the human view setting.
    if args.json_output {
        filters.hide_suspect = false;
    }
    let prepared = filter_results(
        &found.releases,
        &filters,
        Overlays {
            suspect: Some(&flags),
            ..Default::default()
        },
    );
    let show = args
        .show
        .as_ref()
        .map_or(20, |cap| cap.capped_len(prepared.kept.len()));
    let rows: Vec<_> = prepared
        .displayed(show)
        .iter()
        .map(|&i| {
            let release = &found.releases[i];
            DisplayRow {
                release,
                library_match: library.match_title(&release.title, schedule.as_ref(), Some(today)),
                suspect: prepared.flags[i].as_ref(),
            }
        })
        .collect();
    if args.json_output {
        json_output(&rows)?;
        return Ok(u8::from(rows.is_empty()));
    }
    // Do not turn a reference display failure into an unattended POST.
    // A radix TOML seed floor can be too wide for decimal output even when
    // it is a valid filter and some rows survive it.
    if args.assume_yes
        && displayed_seed_floor(&filters).is_some_and(|floor| !floor.fits_python_decimal())
    {
        return Err(Failure::Operational(
            "grab not sent: the displayed seeder floor exceeds the decimal digit limit".into(),
        ));
    }
    if args.assume_yes
        && (!human_size_fits(filters.max_size_bytes.as_ref())
            || rows
                .iter()
                .any(|row| !human_size_fits(row.release.size_bytes.as_ref())))
    {
        return Err(Failure::Operational(
            "grab not sent: a size in the listing is too large to display without approximation"
                .into(),
        ));
    }
    ui.render_results(&Listing {
        query: &args.query,
        browse: args.browse,
        launch,
        results: &prepared,
        matched_indexers: found.matched_indexers.as_deref(),
        library: &library,
        rows: &rows,
    })?;
    if let Some(status) = library.show_status(schedule.as_ref(), today, ui.width()) {
        ui.show_status(&status)?;
    }
    if rows.is_empty() {
        return Ok(1);
    }
    if args.assume_yes && incomplete && !args.allow_incomplete {
        return Err(Failure::Operational(
            "grab not sent: incomplete search; review the results or pass --allow-incomplete"
                .into(),
        ));
    }
    grab_releases(args, &settings, &rows, ui).await
}

fn json_output(rows: &[DisplayRow<'_>]) -> io::Result<()> {
    let payload: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let r = row.release;
            let kind = release_kind(&r.title);
            let languages = release_languages(&r.title)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            r.as_json(
                index + 1,
                row.library_match.as_deref(),
                row.suspect.map(|s| s.reason()),
                &languages,
                (kind != Kind::Unknown).then(|| kind.to_string()).as_deref(),
            )
        })
        .collect();
    let mut out = io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &payload).map_err(io::Error::from)?;
    writeln!(out)?;
    out.flush()
}

fn warn_omitted(plan: &GrabPlan, ui: &TerminalUi) -> io::Result<()> {
    if !plan.ungrabbable.is_empty() {
        let positions = plan
            .ungrabbable
            .iter()
            .map(|i| (i + 1).to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let s = if plan.ungrabbable.len() == 1 { "" } else { "s" };
        ui.warning(&format!(
            "skipping result{s} {positions}: no guid/indexerId, so Prowlarr cannot grab them"
        ))?;
    }
    for &(omitted, kept) in &plan.shared {
        ui.warning(&shared_target_note(omitted + 1, kept + 1))?;
    }
    Ok(())
}

async fn grab_releases(
    args: &Arguments,
    settings: &Settings,
    rows: &[DisplayRow<'_>],
    ui: &TerminalUi,
) -> Result<u8> {
    let mut pending = if args.grab_top {
        Some(vec![
            rows.iter()
                .position(|row| row.release.can_grab())
                .ok_or_else(|| {
                    Failure::Operational(
                        "no displayed release can be grabbed (missing guid/indexerId)".into(),
                    )
                })?,
        ])
    } else {
        args.grab_spec
            .as_deref()
            .map(|s| parse_selection(s, rows.len()))
            .transpose()
            .map_err(Failure::Usage)?
    };
    let explicit = pending.is_some();
    if !explicit && (args.list_only || !ui.can_prompt()) {
        return Ok(0);
    }
    let mut explicit_round = explicit;
    let mut relist = false;
    let (count, plan) = loop {
        let selected = if let Some(picks) = pending.take() {
            picks
        } else {
            if relist {
                ui.render_selection_list(rows)?;
            }
            relist = true;
            let Some(spec) = ui.ask_selection(rows.len())? else {
                if explicit {
                    ui.cancelled()?;
                    return Ok(1);
                }
                return Ok(0);
            };
            match parse_selection(&spec, rows.len()) {
                Ok(picks) => picks,
                Err(e) => {
                    ui.invalid_selection(&e)?;
                    continue;
                }
            }
        };
        let plan = plan_grabs(selected.iter().map(|&i| (i, rows[i].release)));
        warn_omitted(&plan, ui)?;
        if plan.send.is_empty() {
            let msg = "none of the selected releases can be grabbed";
            if explicit_round {
                return Err(Failure::Operational(msg.into()));
            }
            ui.invalid_selection(msg)?;
            continue;
        }
        if args.assume_yes && !confirmation_size_fits(plan.send.iter().map(|&i| rows[i].release)) {
            return Err(Failure::Operational(
                "grab not sent: the confirmation total is too large to display without approximation".into(),
            ));
        }
        ui.render_confirmation(rows, &plan.send)?;
        if args.assume_yes {
            break (selected.len(), plan);
        }
        match ui.confirm()? {
            ConfirmationAction::Edit => {
                explicit_round = false;
                relist = true;
            }
            ConfirmationAction::Cancel => {
                ui.cancelled()?;
                return Ok(1);
            }
            ConfirmationAction::Proceed => break (selected.len(), plan),
        }
    };
    // A separate client/pool means a prior search cannot consume grab slots.
    let client =
        ProwlarrClient::new(&settings.base_url, &settings.api_key).map_err(Failure::Usage)?;
    let mut summary = GrabSummary {
        requested: count,
        attempted: plan.send.len(),
        succeeded: 0,
        skipped: plan.ungrabbable.len(),
        shared: plan.shared.len(),
    };
    for i in plan.send {
        let release = rows[i].release;
        match ui
            .spin(Activity::Grabbing(i + 1), client.grab(release))
            .await
        {
            Ok(()) => {
                summary.succeeded += 1;
                ui.grab_succeeded(i + 1, release)?;
            }
            Err(e) => ui.grab_failed(i + 1, release, &e.message)?,
        }
    }
    ui.final_summary(&summary)?;
    Ok(u8::from(!summary.complete()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn scan_overlaps_search_and_warns_before_render() {
        let (walk, walked) = oneshot::channel();
        let (search, searching) = mpsc::channel();
        let mut warnings = Vec::new();
        let outcome = with_library(
            move || {
                walk.send(()).unwrap();
                searching
                    .recv_timeout(Duration::from_secs(5))
                    .expect("scan ran without search");
                (LibraryScan::default(), vec!["library check skipped".into()])
            },
            LIBRARY_SCAN_BUDGET,
            async {
                search.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(5), walked)
                    .await
                    .expect("search ran without scan")
                    .unwrap();
                Ok(())
            },
            |warning| {
                warnings.push(warning.to_owned());
                Ok(())
            },
        )
        .await;
        outcome.unwrap();
        assert_eq!(warnings, ["library check skipped"]);
    }

    #[tokio::test]
    async fn search_failure_does_not_wait_for_a_blocked_scan() {
        let (walk, walked) = oneshot::channel();
        let (release, wait) = mpsc::channel();
        let work = with_library(
            move || {
                walk.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(5));
                (LibraryScan::default(), vec!["stale warning".into()])
            },
            LIBRARY_SCAN_BUDGET,
            async {
                walked.await.unwrap();
                Err::<(), _>(Failure::Operational("search failed".into()))
            },
            |_| panic!("unexpected warning"),
        );
        let result = tokio::time::timeout(Duration::from_secs(2), work)
            .await
            .expect("search failure waited for the filesystem");
        assert!(matches!(result, Err(Failure::Operational(msg)) if msg == "search failed"));
        release.send(()).unwrap();
    }

    #[test]
    fn a_scan_ready_before_a_slower_search_keeps_ownership_even_past_budget() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let movies = tempfile::tempdir().unwrap();
            std::fs::create_dir(movies.path().join("Fixture (2024)")).unwrap();
            let (release, wait) = mpsc::channel();
            let (finish, search) = oneshot::channel();
            let work = with_library(
                move || {
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    scan_libraries(&crate::library::LibraryRoots {
                        movies_dir: Some(movies.path().to_owned()),
                        ..Default::default()
                    })
                },
                Duration::ZERO,
                async { Ok(search.await.unwrap()) },
                |_| panic!("a completed scan should not time out"),
            );
            tokio::pin!(work);
            // Drive the launch deadline past expiry with both results withheld.
            assert!(
                tokio::time::timeout(Duration::from_millis(10), &mut work)
                    .await
                    .is_err()
            );
            release.send(()).unwrap();
            // The only blocking worker must finish the scan before this fence
            // can run. Only then let the search finish.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            finish.send("Fixture 2024 1080p").unwrap();
            let (title, library) = work.await.unwrap();
            assert_eq!(
                library.match_title(title, None, None).as_deref(),
                Some("Fixture (2024)")
            );
        });
    }

    #[tokio::test]
    async fn timed_out_scan_warns_and_keeps_the_search_result() {
        let (release, wait) = mpsc::channel();
        let mut warnings = Vec::new();
        let work = with_library(
            move || {
                let _ = wait.recv_timeout(Duration::from_secs(5));
                (LibraryScan::default(), vec!["stale warning".into()])
            },
            Duration::from_millis(20),
            async { Ok("listing") },
            |warning| {
                warnings.push(warning.to_owned());
                Ok(())
            },
        );
        let (found, library) = tokio::time::timeout(Duration::from_secs(2), work)
            .await
            .expect("no scan deadline")
            .unwrap();
        assert_eq!(found, "listing");
        assert!(library.describe().is_none());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("timed out"));
        release.send(()).unwrap();
    }

    #[tokio::test]
    async fn search_failure_does_not_wait_for_optional_enrichment() {
        let result = tokio::time::timeout(
            Duration::from_millis(200),
            search_with_enrichment(
                Some("Severance"),
                async { Err::<(), _>(Failure::Operational("prowlarr down".into())) },
                Some(|_| std::future::pending::<ScheduleResult>()),
                |_| None,
            ),
        )
        .await
        .expect("search failure waited on optional TVmaze enrichment");
        assert!(matches!(result, Err(Failure::Operational(msg)) if msg == "prowlarr down"));
    }

    #[test]
    fn runtime_teardown_does_not_wait_on_abandoned_blocking_work_after_required_work() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (block_entered_tx, block_entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let required_done = Arc::new(AtomicBool::new(false));
        let required_flag = Arc::clone(&required_done);

        let guard = BackgroundShutdown(Some(runtime));
        let outcome = guard.block_on(async move {
            // Stand-in for an abandoned blocking task (e.g. reqwest GAI DNS
            // spawned via spawn_blocking) whose outer future was dropped.
            drop(tokio::task::spawn_blocking(move || {
                let _ = block_entered_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }));
            block_entered_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("blocking stand-in never started");

            // Required work (e.g. grabs) still completes before teardown.
            tokio::task::yield_now().await;
            required_flag.store(true, Ordering::SeqCst);
            Ok::<_, Failure>(42u8)
        });
        assert_eq!(outcome.unwrap(), 42);
        assert!(required_done.load(Ordering::SeqCst));

        let teardown_started = std::time::Instant::now();
        drop(guard);
        assert!(
            teardown_started.elapsed() < Duration::from_secs(2),
            "runtime teardown waited on abandoned blocking task: {:?}",
            teardown_started.elapsed()
        );
        let _ = release_tx.send(());
    }

    #[tokio::test]
    async fn doctor_library_root_check_times_out_distinctly() {
        let (_hold, wait) = mpsc::channel::<()>();
        let status = check_root_with(
            move || {
                let _ = wait.recv_timeout(Duration::from_secs(5));
                true
            },
            Duration::from_millis(20),
        )
        .await;
        assert_eq!(status, "timed out");
    }
}
