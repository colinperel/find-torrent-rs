//! Exercise the real binary with synthetic settings and loopback-only services.
#[path = "support/server.rs"]
mod server;
use axum::{Json, Router, body::Bytes, extract::RawQuery, http::StatusCode, routing::get};
use serde_json::{Value, json};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

fn run(root: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_trova"))
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("percent%config"))
        .env("PROWLARR_CONFIG_XML", root.path().join("missing.xml"))
        .env("NO_COLOR", "1")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn help_and_version_keep_their_layout_and_never_read_settings() {
    let root = TempDir::new().unwrap();
    let help = run(&root, &["--help"]);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let help = String::from_utf8(help.stdout).unwrap();
    let config = root.path().join("percent%config/trova/config.toml");
    assert!(help.contains(config.to_str().unwrap()));
    assert!(help.contains("Examples:\n  trova big buck bunny --list-only"));
    assert!(help.contains("Exit codes:\n  0  success"));
    let version = run(&root, &["--version"]);
    assert!(version.status.success() && version.stderr.is_empty());
    assert_eq!(
        version.stdout,
        format!("trova {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
}

#[test]
fn help_and_version_defer_unknown_options() {
    let root = TempDir::new().unwrap();
    for (args, flag) in [
        (&["-Z", "-h"][..], "-h"),
        (&["-Zh", "-h"], "-h"),
        (&["--unknown=--help", "--version"], "--version"),
        (&["-jZ", "--help", "--grab"], "--help"),
        (&["-Z", "-i=--version", "-hn", "broken"], "-h"),
    ] {
        let result = run(&root, args);
        assert!(result.status.success(), "{args:?}: {result:?}");
        assert!(result.stderr.is_empty(), "{args:?}: {result:?}");
        assert_eq!(result.stdout, run(&root, &[flag]).stdout, "{args:?}");
    }
}

#[test]
fn only_syntax_and_actions_before_help_or_version_can_block_them() {
    let root = TempDir::new().unwrap();
    for (args, flag) in [
        (&["-g1", "-ht"][..], "-h"),
        (&["--version", "-g1", "-t"], "--version"),
        (&["-g1", "-g2", "--help"], "--help"),
        (&["-g1", "--json", "--help"], "--help"),
    ] {
        let result = run(&root, args);
        assert!(result.status.success(), "{args:?}: {result:?}");
        assert!(result.stderr.is_empty(), "{args:?}: {result:?}");
        assert_eq!(result.stdout, run(&root, &[flag]).stdout, "{args:?}");
    }
    for (args, diagnostic) in [
        (&["-g1", "-t", "-h"][..], "--grab-top"),
        (&["-g1", "-th"], "--grab-top"),
        (&["-g1", "-tZ", "--version"], "--grab-top"),
        (&["--list-only", "--grab=", "--version"], "--list-only"),
        (&["-n", "-Z", "-h"], "--show"),
        (&["-Z", "--kind", "broken", "--help"], "--kind"),
        (&["-Z", "--", "--help"], "-Z"),
    ] {
        let result = run(&root, args);
        assert_eq!(result.status.code(), Some(2), "{args:?}: {result:?}");
        assert!(result.stdout.is_empty(), "{args:?}: {result:?}");
        let text = String::from_utf8(result.stderr).unwrap();
        assert!(text.contains(diagnostic), "{args:?}: {text}");
        assert!(!text.contains("PROWLARR_CONFIG_XML"), "{args:?}: {text}");
    }
}

#[test]
fn malformed_cli_is_diagnosed_before_config_without_ansi_from_argv() {
    let root = TempDir::new().unwrap();
    let result = run(&root, &["sample", "--protocol", "\x1b[5mnot-a-protocol"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("--protocol") && text.contains("usenet"));
    assert!(!text.contains('\x1b') && !text.contains("config.xml"));
}

#[test]
fn invalid_bounds_and_choices_are_usage_errors_before_settings() {
    let root = TempDir::new().unwrap();
    for (flag, value, reason) in [
        ("--show", "-1", "must be 1 or greater"),
        ("--show", "0", "must be 1 or greater"),
        ("--limit", "0", "must be 1 or greater"),
        ("--limit", "-5", "must be 1 or greater"),
        ("--min-seeders", "-1", "cannot be negative"),
        ("--max-size", "0", "must be a positive size"),
        ("--max-size", "-1", "must be a number"),
        ("--max-size", "nan", "must be a number"),
        ("--max-size", "NaN", "must be a number"),
        ("--max-size", "inf", "must be a number"),
        ("--protocol", "?", "must be one of: torrent, usenet, any"),
        ("--kind", "pack", "a similar value exists: 'packs'"),
    ] {
        let args = ["movie", flag, value];
        let output = run(&root, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let text = String::from_utf8(output.stderr).unwrap();
        for expected in [flag, reason, "--help"] {
            assert!(text.contains(expected), "{args:?}: {text}");
        }
        assert!(!text.contains('\x1b') && !text.contains("PROWLARR_CONFIG_XML"));
    }
}

#[test]
fn valid_tui_launch_loads_settings_before_checking_for_a_terminal() {
    let root = TempDir::new().unwrap();
    let result = run(&root, &["--tui"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("PROWLARR_CONFIG_XML"), "{text}");
    assert!(!text.contains("interactive terminal"));
}

async fn server_with_releases(releases: Value) -> server::Server {
    let indexers = get(|| async { Json(json!([{"id": 1, "name": "fixture", "enable": true}])) });
    let search = get(move || async move { Json(releases) });
    server::Server::start(
        Router::new()
            .route("/api/v1/indexer", indexers)
            .route("/api/v1/search", search),
    )
    .await
}

fn search_command(root: &TempDir, fake: &server::Server) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trova"));
    cmd.env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("PROWLARR_API_KEY", "fixture-key")
        .env("PROWLARR_URL", &fake.url)
        .env("TROVA_TVMAZE_URL", &fake.url)
        .arg("--no-color")
        .stdin(Stdio::null());
    cmd
}

async fn execute(mut cmd: Command, args: &[&str]) -> Output {
    cmd.args(args);
    tokio::task::spawn_blocking(move || cmd.output())
        .await
        .unwrap()
        .unwrap()
}

#[derive(Clone, Copy)]
enum SearchFault {
    None,
    IndexerFailure,
    InvalidIndexer,
    ConflictingIndexer,
    InvalidRelease,
    AirDates,
}

async fn grab_server(fault: SearchFault) -> (server::Server, Arc<Mutex<Vec<String>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let fake = server::Server::start(Router::new().fallback(move |req: axum::extract::Request| {
        let request = format!("{} {}", req.method(), req.uri().path());
        recorded.lock().unwrap().push(request.clone());
        async move {
            let upstream_failure = (StatusCode::BAD_GATEWAY, "private-upstream-body");
            let mut rows = Vec::new();
            match request.as_str() {
                "GET /api/v1/indexer" => {
                    rows.push(json!({"id": 1, "name": "fixture", "enable": true}));
                    match fault {
                        SearchFault::IndexerFailure => {
                            rows.push(json!({"id": 2, "name": "broken", "enable": true}))
                        }
                        SearchFault::InvalidIndexer => rows.push(Value::Null),
                        SearchFault::ConflictingIndexer => {
                            rows.push(json!({"id": 2, "name": "other", "enable": true}));
                            rows.push(json!({"id": 2, "name": "other", "enable": false}));
                        }
                        _ => {}
                    }
                }
                "GET /api/v1/search" => {
                    if req.uri().query().unwrap().contains("indexerIds=2") {
                        return Err(upstream_failure);
                    }
                    rows.push(
                        json!({"title":"Example.S01E01", "protocol":"torrent", "seeders":11,
                                     "guid":"synthetic", "indexerId":1}),
                    );
                    if matches!(fault, SearchFault::InvalidRelease) {
                        rows.push(Value::Null);
                    }
                }
                "GET /singlesearch/shows" if matches!(fault, SearchFault::AirDates) => {
                    return Err(upstream_failure);
                }
                "POST /api/v1/search" => {}
                _ => return Err((StatusCode::NOT_FOUND, "no match")),
            }
            Ok(Json(rows))
        }
    }))
    .await;
    (fake, requests)
}

#[tokio::test]
async fn invalid_grabs_do_not_contact_either_service() {
    let root = TempDir::new().unwrap();
    let (fake, requests) = grab_server(SearchFault::None).await;
    let query = "Example S01E01";
    for spec in ["", "  ", "1,,2", "x", "1-", "0", "+０-2", "3-2", "99,0"] {
        let args = [query, "--grab", spec, "--yes"];
        // A missing configuration must not hide the syntax error.
        let unconfigured = run(&root, &args);
        assert_eq!(unconfigured.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&unconfigured.stderr).contains("--grab"));
        let configured = execute(search_command(&root, &fake), &args).await;
        assert_eq!(configured.status.code(), Some(2), "{spec}");
    }
    for args in [
        &[query, "--grab-top"][..],
        &[query, "--grab", "1"],
        &[query, "--allow-incomplete", "--grab-top"],
        &[query, "--allow-incomplete", "--yes"],
    ] {
        let output = execute(search_command(&root, &fake), args).await;
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
    }
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn duplicate_indexers_are_searched_once_in_discovery_order() {
    let root = TempDir::new().unwrap();
    let searches = Arc::new(Mutex::new(Vec::new()));
    let recorded = searches.clone();
    let indexers = get(|| async {
        Json(json!([
            {"id": 2, "name": "Beta", "enable": true},
            {"id": 1, "name": "Alpha", "enable": true},
            {"id": 2, "name": "Beta", "enable": true}
        ]))
    });
    let search = get(move |RawQuery(query): RawQuery| async move {
        let id = url::form_urlencoded::parse(query.unwrap().as_bytes())
            .find(|(key, _)| key == "indexerIds")
            .unwrap()
            .1
            .parse::<u64>()
            .unwrap();
        recorded.lock().unwrap().push(id);
        // No hash or GUID: content folding cannot hide duplicate requests.
        Json(json!([{"title": format!("Film {id}"), "indexerId": id,
                     "protocol": "torrent", "seeders": 10}]))
    });
    let fake = server::Server::start(
        Router::new()
            .route("/api/v1/indexer", indexers)
            .route("/api/v1/search", search),
    )
    .await;
    for (filter, ids, expected) in [
        (&[][..], vec![1, 2], vec!["Film 2", "Film 1"]),
        (&["--indexer", "bET"], vec![2], vec!["Film 2"]),
    ] {
        let mut cmd = search_command(&root, &fake);
        cmd.args(["film", "--json", "--sort", "prowlarr"]);
        let output = execute(cmd, filter).await;
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        let rows: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        let titles: Vec<_> = rows.iter().map(|r| r["title"].as_str().unwrap()).collect();
        let mut calls = std::mem::take(&mut *searches.lock().unwrap());
        calls.sort_unstable();
        assert_eq!(calls, ids, "{titles:?}");
        assert_eq!(titles, expected);
    }
}

#[tokio::test]
async fn incomplete_searches_require_explicit_consent_before_any_post() {
    let root = TempDir::new().unwrap();
    let dir = root.path().join("config/trova");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), "airdates = true\n").unwrap();
    for (query, fault, warning) in [
        ("film", SearchFault::IndexerFailure, "indexer broken failed"),
        (
            "film",
            SearchFault::InvalidIndexer,
            "skipped 1 invalid indexer row",
        ),
        (
            "film",
            SearchFault::ConflictingIndexer,
            "skipped 2 invalid indexer rows",
        ),
        (
            "film",
            SearchFault::InvalidRelease,
            "skipped 1 invalid release row",
        ),
        ("Example S01E01", SearchFault::AirDates, "TVmaze"),
        ("Example", SearchFault::AirDates, "TVmaze"),
    ] {
        let (fake, requests) = grab_server(fault).await;
        for (args, code, posts) in [
            (&[query, "--json"][..], 0, 0),
            (&[query, "--list-only"], 0, 0),
            (&[query, "--grab", "1", "--yes"], 1, 0),
            (&[query, "--grab-top", "--yes"], 1, 0),
            (&[query, "--grab-top", "--yes", "--allow-incomplete"], 0, 1),
            (&[query, "--grab", "1", "--yes", "--allow-incomplete"], 0, 1),
        ] {
            requests.lock().unwrap().clear();
            let output = execute(search_command(&root, &fake), args).await;
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert_eq!(output.status.code(), Some(code), "{args:?}: {stderr}");
            assert!(stderr.contains(warning), "{args:?}: {stderr}");
            assert!(!stderr.contains("private-upstream-body") && !stderr.contains(&fake.url));
            if code == 1 {
                assert!(stderr.contains("grab not sent") && stderr.contains("--allow-incomplete"));
            }
            if args.contains(&"--json") {
                let rows: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(rows[0]["title"], "Example.S01E01");
            }
            let paths = requests.lock().unwrap();
            if matches!(fault, SearchFault::ConflictingIndexer) {
                assert_eq!(
                    paths.iter().filter(|p| *p == "GET /api/v1/search").count(),
                    1
                );
            }
            assert_eq!(
                paths.iter().filter(|p| p.starts_with("POST ")).count(),
                posts,
                "{args:?}"
            );
        }
    }
}

#[tokio::test]
async fn displayed_bounds_and_missing_or_disabled_airdates_are_not_lookup_failures() {
    let root = TempDir::new().unwrap();
    let (fake, requests) = grab_server(SearchFault::None).await;
    let run = async |spec: &str| {
        execute(
            search_command(&root, &fake),
            &["Example", "--grab", spec, "--yes"],
        )
        .await
    };
    let output = run("2").await;
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("out of range (1-1)"));
    assert_eq!(
        *requests.lock().unwrap(),
        ["GET /api/v1/indexer", "GET /api/v1/search"]
    );
    let dir = root.path().join("config/trova");
    std::fs::create_dir_all(&dir).unwrap();
    for enabled in [true, false] {
        std::fs::write(dir.join("config.toml"), format!("airdates = {enabled}\n")).unwrap();
        requests.lock().unwrap().clear();
        let output = run("1").await;
        assert_eq!(output.status.code(), Some(0));
        assert!(output.stderr.is_empty());
        let paths = requests.lock().unwrap();
        assert_eq!(
            paths.iter().any(|p| p == "GET /singlesearch/shows"),
            enabled
        );
        assert_eq!(
            paths.iter().filter(|p| *p == "POST /api/v1/search").count(),
            1
        );
    }
}

#[tokio::test]
async fn search_and_scan_warnings_reach_the_terminal_before_the_first_result() {
    let fake = server_with_releases(json!([null, {"title":"Visible.Film.2011","indexer":"fixture","protocol":"torrent","seeders":11}])).await;
    let root = TempDir::new().unwrap();
    let merged = root.path().join("output");
    let stream = std::fs::File::create(&merged).unwrap();
    let mut cmd = search_command(&root, &fake);
    cmd.args(["example", "--list-only"])
        .env("TROVA_MOVIES_DIR", root.path().join("missing"))
        .stdout(stream.try_clone().unwrap())
        .stderr(stream);
    let status = tokio::task::spawn_blocking(move || cmd.status())
        .await
        .unwrap()
        .unwrap();
    let text = std::fs::read_to_string(&merged).unwrap();
    assert!(status.success(), "{text}");
    let row = text.find("Visible.Film.2011").unwrap();
    let upstream = text.find("skipped 1 invalid release row").unwrap();
    let library = text.find("movie library check skipped").unwrap();
    assert!(upstream < library && library < row, "{text}");
}

#[tokio::test]
async fn unattended_grab_sends_wide_id_but_declines_an_approximate_size() {
    const ID: &str = "340282366920938463463374607431768211457";
    let posts = Arc::new(Mutex::new(Vec::new()));
    let recorded = posts.clone();
    let fake = server::Server::start(Router::new()
        .route("/api/v1/indexer", get(|| async { format!(r#"[{{"id":{ID},"name":"Fixture","enable":true}}]"#) }))
        .route("/api/v1/search", get(|RawQuery(query): RawQuery| async move {
            let size = if query.unwrap().contains("query=enormous") { "10000000000000000000000000000000000000000" } else { "1073741824" };
            format!(r#"[{{"title":"Fixture","protocol":"torrent","seeders":8,"guid":"synthetic","indexerId":{ID},"size":{size}}}]"#)
        }).post(move |body: Bytes| async move {
            recorded.lock().unwrap().push(body);
            StatusCode::NO_CONTENT
        })))
        .await;
    let root = TempDir::new().unwrap();
    for (query, status) in [("enormous", 1), ("ordinary", 0)] {
        let mut cmd = search_command(&root, &fake);
        let run =
            tokio::task::spawn_blocking(move || cmd.args([query, "--grab-top", "--yes"]).output())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(run.status.code(), Some(status));
        if status == 1 {
            assert!(
                String::from_utf8(run.stderr)
                    .unwrap()
                    .contains("grab not sent")
            );
            assert!(posts.lock().unwrap().is_empty());
        }
    }
    let posts = posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    let post: Value = serde_json::from_slice(&posts[0]).unwrap();
    assert_eq!(post["indexerId"].as_number().unwrap().as_str(), ID);
    assert_eq!(post["guid"], "synthetic");
}

#[tokio::test]
async fn emoji_variation_selectors_keep_table_cells_aligned() {
    let title = format!("Mixed.❤️.Film.2012.{}.END", "🛰️".repeat(10));
    let fake=server_with_releases(json!([{"title":title,"indexer":"Tracker #️⃣","protocol":"torrent","seeders":8,"size":500,"indexerId":1,"guid":"one"}])).await;
    let root = TempDir::new().unwrap();
    let mut cmd = search_command(&root, &fake);
    cmd.args(["example", "--list-only"])
        .env("UNICODE_VERSION", "latest")
        .env("COLUMNS", "80");
    let run = tokio::task::spawn_blocking(move || cmd.output())
        .await
        .unwrap()
        .unwrap();
    assert!(run.status.success());
    let out = String::from_utf8(run.stdout).unwrap();
    let row = out.lines().find(|s| s.contains("Mixed.")).unwrap();
    // The 80-column projection produced by the pinned Rich oracle. Indexer and
    // title both contain VS16: counting scalars independently shifts the row.
    assert_eq!(
        row,
        "  1   Mixed.❤️.Film.…🛰️🛰️🛰️🛰️🛰️🛰️…          8         500 B       ?   Tracker #️⃣"
    );
}

#[cfg(unix)]
#[test]
fn first_run_points_to_setup_without_creating_state_or_writing_to_stdout() {
    let root = TempDir::new().unwrap();
    for args in [&[][..], &["--doctor"], &["--tui"], &["sample", "--json"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_trova"))
            .env_clear()
            .env("HOME", root.path())
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let text = String::from_utf8(output.stderr).unwrap();
        assert!(text.contains("trova --init-config"), "{text}");
        if args.is_empty() {
            assert!(
                text.contains("trova --tui") && text.contains("--list-only"),
                "{text}"
            );
        } else {
            assert!(text.contains("no API key"), "{text}");
        }
        assert!(!root.path().join("config").exists());
    }
}

#[cfg(unix)]
#[test]
fn init_config_creates_private_starter_and_refuses_overwrite() {
    use std::os::unix::fs::PermissionsExt;

    let root = TempDir::new().unwrap();
    let first = run(&root, &["--init-config"]);
    assert!(first.status.success(), "{first:?}");
    assert!(first.stderr.is_empty());
    let stdout = String::from_utf8(first.stdout).unwrap();
    let config = root.path().join("percent%config/trova/config.toml");
    assert!(stdout.contains(config.to_str().unwrap()), "{stdout}");
    assert!(stdout.contains("PROWLARR_API_KEY"), "{stdout}");
    assert!(stdout.contains("PROWLARR_CONFIG_XML"), "{stdout}");
    assert!(stdout.contains("trova --doctor"), "{stdout}");
    assert!(stdout.contains("trova --tui"), "{stdout}");
    assert!(
        stdout.contains("api_key") && stdout.contains("PROWLARR_URL"),
        "{stdout}"
    );
    assert!(config.is_file());
    let mode = std::fs::metadata(&config).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let second = run(&root, &["--init-config"]);
    assert_eq!(second.status.code(), Some(2));
    assert!(second.stdout.is_empty());
    let stderr = String::from_utf8(second.stderr).unwrap();
    assert!(stderr.contains("already exists"), "{stderr}");
}

#[cfg(not(unix))]
#[test]
fn init_config_refuses_on_non_unix_without_creating_files() {
    let root = TempDir::new().unwrap();
    let result = run(&root, &["--init-config"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(stderr.contains("PROWLARR_API_KEY"), "{stderr}");
    assert!(!root.path().join("percent%config").exists());
}

#[tokio::test]
async fn doctor_checks_connectivity_library_and_terminal_without_search_grab_tvmaze_or_secrets() {
    let paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = paths.clone();
    let fake = server::Server::start(Router::new().fallback(move |req: axum::extract::Request| {
        let recorded = recorded.clone();
        async move {
            let path = req.uri().path().to_owned();
            recorded.lock().unwrap().push(path.clone());
            if path == "/api/v1/indexer" {
                (
                    StatusCode::OK,
                    Json(json!([
                        {"id": 1, "name": "enabled-one", "enable": true},
                        {"id": 2, "name": "disabled-one", "enable": false},
                        {"id": 3, "name": "enabled-two", "enable": true}
                    ])),
                )
            } else {
                (StatusCode::NOT_FOUND, Json(json!({"error": "unexpected"})))
            }
        }
    }))
    .await;

    let root = TempDir::new().unwrap();
    let movies = root.path().join("secret-movies-root");
    let missing_tv = root.path().join("secret-missing-tv-root");
    std::fs::create_dir_all(&movies).unwrap();

    let mut cmd = search_command(&root, &fake);
    cmd.args(["--doctor"])
        .env("TROVA_MOVIES_DIR", &movies)
        .env("TROVA_TV_DIR", &missing_tv);
    let output = tokio::task::spawn_blocking(move || cmd.output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("config.toml: absent"), "{stdout}");
    assert!(
        stdout.contains("target: profile=default, scheme=http"),
        "{stdout}"
    );
    assert!(stdout.contains("api_key: configured"), "{stdout}");
    assert!(stdout.contains("movies library: available"), "{stdout}");
    assert!(
        stdout.contains("tv library: unavailable (not a readable directory)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("terminal: interactive=no, prompt=no, color_pref=disabled"),
        "{stdout}"
    );
    assert!(
        stdout.contains("prowlarr: ok (2 usable indexers)"),
        "{stdout}"
    );

    // Must never leak API key, host/port, inferred loopback label, or filesystem paths.
    assert!(!stdout.contains("fixture-key"), "{stdout}");
    assert!(!stdout.contains(&fake.url), "{stdout}");
    assert!(!stdout.contains("127.0.0.1"), "{stdout}");
    assert!(!stdout.contains("loopback"), "{stdout}");
    assert!(!stdout.contains("secret-movies-root"), "{stdout}");
    assert!(!stdout.contains("secret-missing-tv-root"), "{stdout}");

    // Only /api/v1/indexer was called: no searches, grabs, or TVmaze lookups.
    assert_eq!(*paths.lock().unwrap(), vec!["/api/v1/indexer"]);
}

#[test]
fn doctor_transport_failure_omits_origin_on_both_stdout_and_stderr() {
    let root = TempDir::new().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_trova"))
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("PROWLARR_API_KEY", "fixture-key")
        .env("PROWLARR_URL", "http://127.0.0.1:0/")
        .env("NO_COLOR", "1")
        .args(["--doctor"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stdout.contains("prowlarr: failed"), "{stdout}");
    assert!(stderr.contains("error:"), "{stderr}");
    for stream in [&stdout, &stderr] {
        assert!(stream.contains("cannot reach Prowlarr"), "{stream}");
        assert!(!stream.contains("127.0.0.1"), "{stream}");
        assert!(!stream.contains("http://127.0.0.1:0"), "{stream}");
        assert!(!stream.contains("fixture-key"), "{stream}");
    }
}

#[test]
fn doctor_config_errors_never_echo_private_paths_urls_or_keys() {
    let root = TempDir::new().unwrap();
    let private_xml = root.path().join("private-secret-prowlarr.xml");
    let bad_url = "https://private-prowlarr.example.invalid/secret-path?token=abc";
    let bad_key = "secret\tkey-value";

    let xml_err = Command::new(env!("CARGO_BIN_EXE_trova"))
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("PROWLARR_CONFIG_XML", &private_xml)
        .env("NO_COLOR", "1")
        .args(["--doctor"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(xml_err.status.code(), Some(2));
    let xml_text = format!(
        "{}{}",
        String::from_utf8(xml_err.stdout).unwrap(),
        String::from_utf8(xml_err.stderr).unwrap()
    );
    assert!(xml_text.contains("PROWLARR_CONFIG_XML"), "{xml_text}");
    assert!(
        !xml_text.contains("private-secret-prowlarr.xml"),
        "{xml_text}"
    );

    let url_err = Command::new(env!("CARGO_BIN_EXE_trova"))
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("PROWLARR_API_KEY", "fixture-key")
        .env("PROWLARR_URL", bad_url)
        .env("NO_COLOR", "1")
        .args(["--doctor"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(url_err.status.code(), Some(2));
    let url_text = format!(
        "{}{}",
        String::from_utf8(url_err.stdout).unwrap(),
        String::from_utf8(url_err.stderr).unwrap()
    );
    assert!(url_text.contains("PROWLARR_URL"), "{url_text}");
    assert!(
        !url_text.contains("private-prowlarr.example.invalid"),
        "{url_text}"
    );
    assert!(!url_text.contains("secret-path"), "{url_text}");

    let key_err = Command::new(env!("CARGO_BIN_EXE_trova"))
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("config"))
        .env("PROWLARR_API_KEY", bad_key)
        .env("NO_COLOR", "1")
        .args(["--doctor"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(key_err.status.code(), Some(2));
    let key_text = format!(
        "{}{}",
        String::from_utf8(key_err.stdout).unwrap(),
        String::from_utf8(key_err.stderr).unwrap()
    );
    assert!(key_text.contains("PROWLARR_API_KEY"), "{key_text}");
    assert!(!key_text.contains("key-value"), "{key_text}");
}

#[tokio::test]
async fn doctor_distinguishes_failures_without_leaking_origin_indexers_or_upstream_text() {
    const PRIVATE: &str = "raw-upstream-secret-body-token-12345";
    for (status, body, expected) in [
        (
            StatusCode::UNAUTHORIZED,
            PRIVATE,
            "check the Prowlarr API key",
        ),
        (StatusCode::FORBIDDEN, PRIVATE, "check the Prowlarr API key"),
        (StatusCode::INTERNAL_SERVER_ERROR, PRIVATE, "HTTP 500"),
        (StatusCode::GATEWAY_TIMEOUT, PRIVATE, "timed out"),
        (StatusCode::OK, PRIVATE, "invalid indexer data"),
        (StatusCode::OK, "{}", "invalid indexer data"),
        (StatusCode::OK, "[null]", "invalid indexer data"),
        (StatusCode::OK, "[]", "no enabled indexers"),
        (
            StatusCode::OK,
            r#"[{"id":1,"name":"private-name","enable":false}]"#,
            "no enabled indexers",
        ),
    ] {
        let fake = server::Server::start(Router::new().route(
            "/api/v1/indexer",
            get(move || async move { (status, body) }),
        ))
        .await;
        let root = TempDir::new().unwrap();
        let mut cmd = search_command(&root, &fake);
        cmd.args(["--doctor"]);
        let output = tokio::task::spawn_blocking(move || cmd.output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stdout.contains("prowlarr: failed"), "{stdout}");
        for stream in [&stdout, &stderr] {
            assert!(stream.contains(expected), "{status}: {stream}");
            for hidden in [PRIVATE, "fixture-key", "private-name", "127.0.0.1"] {
                assert!(!stream.contains(hidden), "{stream}");
            }
        }
    }
}

/// The `--json` contract byte for byte: field names and order, row order,
/// nulls, integers wider than 128 bits, and UTC timestamps with microseconds.
#[tokio::test]
async fn json_listing_matches_the_fixture_exactly() {
    const RELEASES: &str = include_str!("cli_json/releases.json");
    let fake = server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id": 1, "name": "Fixture", "enable": true}])) }),
            )
            .route("/api/v1/search", get(|| async { RELEASES })),
    )
    .await;
    let root = TempDir::new().unwrap();
    let movies = root.path().join("movies");
    std::fs::create_dir_all(movies.join("Example Film (2012)")).unwrap();
    let mut cmd = search_command(&root, &fake);
    cmd.env("TROVA_MOVIES_DIR", &movies);
    let args = [
        "example",
        "--json",
        "--sort",
        "prowlarr",
        "--protocol",
        "any",
        "-s",
        "0",
    ];
    let output = execute(cmd, &args).await;
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        include_str!("cli_json/listing.json")
    );
}
