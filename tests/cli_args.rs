use std::path::Path;
use std::process::Command;

use clap::error::ErrorKind;
use find_torrent::cli::{Arguments, parse_args, parse_selection};
use find_torrent::models::{ConfigDefaults, ProtocolFilter, SortOrder};
use find_torrent::titles::KindFilter;

fn parse<const N: usize>(args: [&str; N]) -> Result<Arguments, clap::Error> {
    parse_args(["find-torrent"].into_iter().chain(args))
}

#[test]
fn explicit_filter_switches_override_toml_in_either_direction() {
    let defaults = ConfigDefaults {
        english_only: Some(true),
        hide_suspect: Some(false),
        ..Default::default()
    };
    for mode in ["--list-only", "--tui"] {
        let launch = parse(["film", mode, "--all-languages", "--hide-suspect"])
            .unwrap()
            .resolve_filters(&defaults);
        assert!(!launch.filters.english_only && launch.filters.hide_suspect);
    }
    for (first, second) in [
        ("--english-only", "--all-languages"),
        ("--include-suspect", "--hide-suspect"),
    ] {
        assert!(parse(["film", first, second]).is_err());
        assert!(parse(["--doctor", second]).is_err());
    }
}

#[test]
fn accepts_short_flags_before_and_after_trimmed_query_terms() {
    let args = parse([
        "-i",
        " archive  ",
        "  Film ",
        "  ",
        " title ",
        "--limit",
        "9",
        "-n",
        "20",
        "-s",
        "0",
        "-S",
        " 4.5GiB ",
        "-p",
        " ANY ",
        "--sort",
        " OLDEST ",
        "-c",
        "movies,5000",
        "-g",
        "1-3,7",
        "-y",
        "-r",
        "--no-color",
        "--resolution",
        "1080P, sd",
        "--kind",
        "packs",
        "--english-only",
        "--include-suspect",
    ])
    .unwrap();
    assert_eq!(args.query, "Film title");
    assert_eq!(args.indexer.as_deref(), Some("archive"));
    assert_eq!(args.limit, 9.into());
    assert_eq!(args.show, Some(20.into()));
    assert_eq!(args.grab_spec.as_deref(), Some("1-3,7"));
    assert!(args.wants_grab() && args.assume_yes && args.remote && args.no_color);
    assert!(!args.browse && !args.tui && !args.grab_top && !args.json_output && !args.list_only);
    let launched = args.resolve_filters(&ConfigDefaults::default());
    assert_eq!(launched.categories, Some(vec![2000.into(), 5000.into()]));
    assert!(launched.sort_explicit);
    let f = launched.filters;
    assert_eq!(f.min_seeders, 0.into());
    assert_eq!(f.max_size_bytes, Some((9u64 << 29).into()));
    assert_eq!(f.protocol_filter, ProtocolFilter::Any);
    assert_eq!(f.sort_order, SortOrder::Oldest);
    assert_eq!(f.resolution, ["1080p".into(), "SD".into()].into());
    assert_eq!(f.kind, KindFilter::Packs);
    assert!(f.english_only && !f.hide_suspect);
}

#[test]
fn accepts_long_flags_and_action_modes() {
    let args = parse([
        "--browse",
        "--categories=tv",
        "--show",
        "3",
        "--min-seeders",
        "2",
        "--max-size",
        "8",
        "--indexer",
        "index",
        "--protocol",
        "usenet",
        "--grab-top",
        "--yes",
        "--remote",
    ])
    .unwrap();
    assert!(args.browse && args.grab_top && args.wants_grab() && args.assume_yes && args.remote);
    assert!(args.query.is_empty());
    assert_eq!(args.show, Some(3.into()));
    assert_eq!(args.min_seeders, Some(2.into()));
    assert_eq!(args.max_size_bytes, Some((8u64 << 30).into()));
    assert_eq!(args.indexer.as_deref(), Some("index"));
    assert_eq!(args.protocol_filter, Some(ProtocolFilter::Usenet));
    assert_eq!(args.categories, Some(vec![5000.into()]));
    assert_eq!(
        parse(["film", "--grab", "1"]).unwrap().grab_spec.as_deref(),
        Some("1")
    );
    assert!(parse(["film", "-t"]).unwrap().grab_top);
    assert!(parse(["film", "-j"]).unwrap().json_output);
    let listed = parse(["film", "--list-only", "--json"]).unwrap();
    assert!(listed.list_only && listed.json_output && !listed.wants_grab());
    assert!(parse(["--tui"]).unwrap().tui);
    assert!(parse(["-b", "-c", "tv", "--tui", "  "]).unwrap().browse);
    assert_eq!(
        parse(["--", "--part-of-title"]).unwrap().query,
        "--part-of-title"
    );
    assert_eq!(
        parse(["film", "--show=1", "--show=2"]).unwrap().show,
        Some(2.into())
    );
    let huge = "9".repeat(100);
    for spec in ["all", " +０_２, ٤-５, 4", &format!("1-{huge}")] {
        assert!(parse(["film", "--grab", spec, "--yes", "--allow-incomplete"]).is_ok());
    }
}

#[test]
fn rejects_conflicts_and_invalid_values_as_plain_usage_errors() {
    for (args, diagnostic) in [
        (&[][..], "query must not be empty"),
        (&["  "][..], "query must not be empty"),
        (&["film", "--indexer", "  "], "--indexer must not be empty"),
        (&["-b", "film", "-c", "movies"], "takes no query terms"),
        (&["-b"], "requires --categories"),
        (&["-b", "--tui"], "requires --categories"),
        (&["film", "--grab", "", "--grab-top"], "--grab-top"),
        (&["film", "--grab", "1", "--list-only"], "--list-only"),
        (&["film", "--grab-top", "--list-only"], "--list-only"),
        (
            &["film", "--json", "--grab", ""],
            "--json cannot be combined",
        ),
        (
            &["film", "--json", "--grab-top"],
            "--json cannot be combined",
        ),
        (&["film", "--yes"], "--yes requires --grab or --grab-top"),
        (&["film", "--grab-top", "--allow-incomplete"], "--yes"),
        (&["film", "--yes", "--allow-incomplete"], "--grab"),
        (&["film", "--list-only", "--allow-incomplete"], "--yes"),
        (&["film", "--grab", "", "--yes"], "empty item"),
        (&["film", "--grab", "0-2"], "out of range"),
        (&["film", "--grab", "1-0"], "reversed range"),
        (
            &["--tui", "--grab", ""],
            "--tui selects and confirms interactively",
        ),
        (
            &["--tui", "--grab-top"],
            "--tui selects and confirms interactively",
        ),
        (
            &["--tui", "--list-only"],
            "--tui selects and confirms interactively",
        ),
        (
            &["--tui", "--yes"],
            "--tui selects and confirms interactively",
        ),
        (
            &["--tui", "--json"],
            "--tui selects and confirms interactively",
        ),
        (&["film", "--show", "0"], "must be 1 or greater"),
        (&["film", "--limit", "-5"], "must be 1 or greater"),
        (&["film", "--min-seeders", "-1"], "cannot be negative"),
        (&["film", "--max-size", "NaN"], "must be a number"),
        (&["film", "--max-size", "0"], "must be a positive size"),
        (&["film", "--protocol", "nntp"], "torrent, usenet, any"),
        (&["film", "--sort", "invalid"], "must be one of:"),
        (&["film", "--kind", "Packs"], "all, packs, episodes"),
        (
            &["film", "--kind", "pack"],
            "a similar value exists: 'packs'",
        ),
        (
            &["film", "--categories", "tv,"],
            "category list contains an empty item",
        ),
        (
            &["film", "--resolution", "720p,"],
            "resolution must be a comma-separated set",
        ),
        (&["film", "--res", "720p"], "unexpected argument"),
        (&["-V"], "unexpected argument"),
    ] {
        let error =
            parse_args(["find-torrent"].into_iter().chain(args.iter().copied())).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{args:?}");
        assert!(error.use_stderr(), "{args:?}");
        let text = error.to_string();
        assert!(text.contains(diagnostic), "{args:?}: {text}");
        assert!(text.contains("--help"), "{args:?}: {text}");
        assert!(!text.contains('\x1b'), "{args:?}: {text}");
    }
    let browse_error = parse(["--browse"]).unwrap_err().to_string();
    assert!(
        browse_error.contains("Usage: find-torrent"),
        "{browse_error}"
    );
}

#[test]
fn omitted_filters_use_config_but_explicit_launch_flags_win() {
    let config = ConfigDefaults {
        ranking: Default::default(),
        min_seeders: Some(0.into()),
        max_size_bytes: Some(1.into()),
        resolution: Some(["720p".into()].into()),
        protocol_filter: Some(ProtocolFilter::Usenet),
        sort_order: Some(SortOrder::Title),
        english_only: Some(false),
        hide_suspect: Some(true),
        hide_in_library: Some(false),
        season_only: Some(false),
        categories: Some(vec![2000.into()]),
    };
    let args = parse(["film"]).unwrap();
    assert_eq!(args.limit, 400.into());
    assert!(args.show.is_none());
    assert!(args.kind.is_none());
    let builtin = args.resolve_filters(&ConfigDefaults::default());
    assert_eq!(builtin.filters.sort_order, SortOrder::Quality);
    assert_eq!(builtin.filters.min_seeders, 5.into());
    assert!(builtin.filters.prefer_english && !builtin.sort_explicit);
    assert!(!builtin.filters.english_only && builtin.filters.hide_suspect);

    let tui = parse(["film", "--tui"]).unwrap();
    assert!(
        tui.resolve_filters(&ConfigDefaults::default())
            .filters
            .english_only
    );
    let configured = tui.resolve_filters(&config);
    assert_eq!(configured.categories, Some(vec![2000.into()]));
    assert!(configured.sort_explicit);
    assert!(!configured.hide_in_library && !configured.season_only);
    let f = configured.filters;
    assert_eq!(f.min_seeders, 0.into());
    assert_eq!(f.max_size_bytes, Some(1.into()));
    assert_eq!(f.resolution, ["720p".into()].into());
    assert_eq!(f.protocol_filter, ProtocolFilter::Usenet);
    assert_eq!(f.sort_order, SortOrder::Title);
    assert!(!f.prefer_english && !f.english_only && f.hide_suspect);

    let args = parse([
        "film",
        "-s5",
        "-S10M",
        "--resolution=1080p",
        "-p",
        "torrent",
        "--sort=quality",
        "--english-only",
        "--include-suspect",
        "-c",
        "tv",
        "--show=20",
        "--kind=all",
    ])
    .unwrap();
    assert!(args.show.is_some());
    assert_eq!(args.kind, Some(KindFilter::All));
    assert_eq!(
        args.resolve_filters(&config).filters,
        args.resolve_filters(&ConfigDefaults::default()).filters
    );
    assert_eq!(
        args.resolve_filters(&config).categories,
        Some(vec![5000.into()])
    );

    // Even when the application's settings include categories, browse cannot
    // reach filter resolution without a category supplied on the command line.
    assert!(parse(["--browse"]).is_err());
    let browse = parse(["--browse", "-c", "tv"]).unwrap();
    assert_eq!(
        browse.resolve_filters(&config).categories,
        Some(vec![5000.into()])
    );
}

#[test]
fn implicit_sorts_follow_resolved_protocol_and_mode() {
    let usenet = ConfigDefaults {
        protocol_filter: Some(ProtocolFilter::Usenet),
        ..ConfigDefaults::default()
    };
    for (args, default_sort) in [
        (parse(["film"]).unwrap(), SortOrder::Quality),
        (
            parse(["--browse", "-c", "movies"]).unwrap(),
            SortOrder::Seeders,
        ),
    ] {
        assert_eq!(
            args.resolve_filters(&ConfigDefaults::default())
                .filters
                .sort_order,
            default_sort
        );
        let configured = args.resolve_filters(&usenet);
        assert_eq!(configured.filters.sort_order, SortOrder::Newest);
        assert!(!configured.sort_explicit);
        assert_eq!(configured.filters.prefer_english, !args.browse);
    }
    for (args, sort) in [
        (
            parse(["film", "-p", "torrent"]).unwrap(),
            SortOrder::Quality,
        ),
        (
            parse(["-b", "-c", "tv", "-p", "any"]).unwrap(),
            SortOrder::Seeders,
        ),
        (
            parse(["-b", "-c", "tv", "-p", "any", "--sort=title"]).unwrap(),
            SortOrder::Title,
        ),
        (parse(["film", "-p", "any"]).unwrap(), SortOrder::Newest),
    ] {
        assert_eq!(args.resolve_filters(&usenet).filters.sort_order, sort);
    }
}

#[test]
fn selection_is_bounded_distinct_and_keeps_input_order() {
    assert_eq!(
        parse_selection("4, 1 - 3, 2,4-5, +6, 6-6", 6).unwrap(),
        [3, 0, 1, 2, 4, 5]
    );
    assert_eq!(parse_selection(" +０_２, ٤-５, 4", 5).unwrap(), [1, 3, 4]);
    let huge = "9".repeat(100);
    assert_eq!(
        parse_selection(&format!("1-{huge}"), 5).unwrap_err(),
        format!("result {huge} is out of range (1-5)")
    );
    for all in [" all ", "A", " * ", "\u{1e}All\u{1c}"] {
        assert_eq!(parse_selection(all, 3).unwrap(), [0, 1, 2]);
        assert!(parse_selection(all, 0).unwrap().is_empty());
    }
    for (spec, message) in [
        ("", "empty item"),
        (" ", "empty item"),
        (",", "empty item"),
        ("1,,2", "empty item"),
        ("1,", "empty item"),
        ("q", "bad value"),
        ("e", "bad value"),
        ("yes", "bad value"),
        ("0", "out of range"),
        ("1-99999999999", "out of range"),
        ("99", "out of range"),
        ("0-2", "out of range"),
        ("3-2", "reversed range"),
        ("1--२", "reversed range"),
        ("1-", "bad range"),
        ("-1", "bad range"),
        ("1-2-3", "bad range"),
    ] {
        let err = parse_selection(spec, 6).unwrap_err();
        assert!(err.contains(message), "{spec:?}: {err}");
    }
}

#[test]
fn negative_numbers_are_values_and_query_words_stay_together() {
    for word in [
        "-1",
        "-.5",
        "-٠",
        "-０xF",
        "-1_000",
        "-2.Film.2026",
        "-? 2024",
    ] {
        assert_eq!(
            parse(["movie", word]).unwrap().query,
            format!("movie {word}")
        );
        assert_eq!(
            parse(["q", "--indexer", word]).unwrap().indexer.as_deref(),
            Some(word)
        );
        let error = parse(["q", "--grab", word]).unwrap_err();
        assert!(error.to_string().contains("bad range"), "{word}: {error}");
    }
    assert_eq!(
        parse(["q", "--min-seeders", "-０"]).unwrap().min_seeders,
        Some(0.into())
    );
    assert_eq!(
        parse(["-iFoo Bar", "q"]).unwrap().indexer.as_deref(),
        Some("Foo Bar")
    );
    assert!(parse(["q", "--no-color", "--"]).is_err());
    assert_eq!(parse(["--no-color", "q", "--"]).unwrap().query, "q");
    assert_eq!(parse(["q", "--", "--"]).unwrap().query, "q --");
    assert_eq!(parse(["film", "--", "-x"]).unwrap().query, "film -x");
    assert_eq!(
        parse(["--indexer", "-1", "film"])
            .unwrap()
            .indexer
            .as_deref(),
        Some("-1")
    );
    for args in [
        ["film", "--no-color", "extra"],
        ["movie", "--list-only", "2"],
    ] {
        assert_eq!(parse(args).unwrap_err().exit_code(), 2);
    }
}

#[test]
fn help_bundles_check_arity_before_running_actions() {
    for (words, diagnostic) in [
        (&["word", "-bhi"][..], "--indexer"),
        (&["-hi", "--help"], "--indexer"),
        (&["-hn", "--"], "--show"),
        (&["-hn", "-Z"], "--show"),
        (&["--help=x"], "--help"),
        (&["-hb=2"], "--browse"),
        (&["-hb="], "--browse"),
        (&["-h="], "--help"),
        (&["-h-"], "--help"),
    ] {
        let error =
            parse_args(["find-torrent"].into_iter().chain(words.iter().copied())).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{words:?}: {error}");
        assert!(error.use_stderr(), "{words:?}: {error}");
        assert!(error.to_string().contains(diagnostic), "{words:?}: {error}");
    }
    for words in [
        &["-hn", "invalid"][..],
        &["-hninvalid"],
        &["-hZ"],
        &["-hZi"],
        &["-hi", "-? h"],
        &["-hn", "-.５h"],
        &["-hi", "-"],
        &["-hi="],
        &["--help", "-hi"],
        &["--help", "-hb=2"],
    ] {
        let help =
            parse_args(["find-torrent"].into_iter().chain(words.iter().copied())).unwrap_err();
        assert_eq!(help.kind(), ErrorKind::DisplayHelp, "{words:?}: {help}");
    }
    assert_eq!(
        parse(["--version", "-hi"]).unwrap_err().kind(),
        ErrorKind::DisplayVersion
    );
    assert_eq!(
        parse(["--show", "invalid", "-hi"]).unwrap_err().kind(),
        ErrorKind::ValueValidation
    );
}

#[test]
fn help_letters_in_values_or_after_double_dash_stay_literal() {
    let clustered = parse(["word", "-jri=--help"]).unwrap();
    assert!(clustered.json_output && clustered.remote);
    assert_eq!(clustered.indexer.as_deref(), Some("--help"));
    assert_eq!(
        parse(["word", "-ih"]).unwrap().indexer.as_deref(),
        Some("h")
    );
    assert_eq!(
        parse(["word", "-i", "archive-h"])
            .unwrap()
            .indexer
            .as_deref(),
        Some("archive-h")
    );
    assert_eq!(parse(["-.５h", "word"]).unwrap().query, "-.５h word");
    assert_eq!(parse(["--", "-hn", "-hb=2"]).unwrap().query, "-hn -hb=2");
    assert!(parse(["-bc", "movies"]).unwrap().browse);
    assert_eq!(parse(["-bc", "--"]).unwrap_err().exit_code(), 2);
}

#[test]
fn help_and_version_without_settings() {
    // A subprocess keeps process-global env changes away from other tests.
    let fixture = tempfile::tempdir().unwrap();
    let xdg = fixture.path().join("config%dir  with spaces");
    let own_test = std::env::current_exe().unwrap();
    for root in [Path::new("relative"), xdg.as_path()] {
        let output = Command::new(&own_test)
            .args(["--exact", "help_and_version_child"])
            .env_clear()
            .env("HOME", "")
            .env("XDG_CONFIG_HOME", root)
            .env("FIND_TORRENT_ARGS_CHILD", "1")
            .env("CLICOLOR_FORCE", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    for flag in ["-h", "--help", "--version"] {
        let output = Command::new(env!("CARGO_BIN_EXE_find-torrent"))
            .arg(flag)
            .env_clear()
            .env("HOME", fixture.path())
            .env("XDG_CONFIG_HOME", &xdg)
            .env("XDG_STATE_HOME", fixture.path().join("state"))
            .env("XDG_CACHE_HOME", fixture.path().join("cache"))
            .env("PROWLARR_CONFIG_XML", fixture.path().join("missing.xml"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{flag}: {output:?}");
        assert!(output.stderr.is_empty(), "{flag}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        if flag == "--version" {
            assert_eq!(
                stdout,
                concat!("find-torrent ", env!("CARGO_PKG_VERSION"), "\n")
            );
        } else {
            assert!(stdout.contains("Usage: find-torrent"), "{flag}: {stdout}");
        }
    }
}

#[test]
fn help_and_version_child() {
    if std::env::var_os("FIND_TORRENT_ARGS_CHILD").is_none() {
        return;
    }
    let xdg = std::env::var_os("XDG_CONFIG_HOME").unwrap();
    let xdg = Path::new(&xdg);
    let expected = if xdg.is_absolute() {
        xdg.join("find-torrent/config.toml")
    } else {
        "~/.config/find-torrent/config.toml".into()
    };
    for flag in ["-h", "--help"] {
        let error = parse([flag]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::DisplayHelp);
        assert_eq!(error.exit_code(), 0);
        assert!(!error.use_stderr());
        let help = error.to_string();
        assert!(help.contains(expected.to_str().unwrap()), "{help}");
        assert!(help.contains("--remote") && help.contains("Exit codes:"));
        assert!(!help.contains('\x1b'));
    }
    let version = parse(["--version"]).unwrap_err();
    assert_eq!(version.kind(), ErrorKind::DisplayVersion);
    assert_eq!(version.exit_code(), 0);
    assert!(!version.use_stderr());
    assert_eq!(
        version.to_string(),
        concat!("find-torrent ", env!("CARGO_PKG_VERSION"), "\n")
    );
    assert_eq!(parse(["film"]).unwrap().query, "film");
}

#[test]
fn onboarding_flags_preserve_search_terms_and_reject_conflicts() {
    let doctor_query = parse(["doctor"]).unwrap();
    assert!(!doctor_query.doctor && !doctor_query.init_config);
    assert_eq!(doctor_query.query, "doctor");

    let config_init_query = parse(["config", "init"]).unwrap();
    assert!(!config_init_query.doctor && !config_init_query.init_config);
    assert_eq!(config_init_query.query, "config init");

    let init = parse(["--init-config", "--no-color"]).unwrap();
    assert!(init.init_config && !init.doctor && init.no_color && init.query.is_empty());

    let doctor = parse(["--doctor", "--remote", "--no-color"]).unwrap();
    assert!(doctor.doctor && !doctor.init_config && doctor.remote && doctor.no_color);

    for (args, diagnostic) in [
        (
            &["--init-config", "--doctor"][..],
            "--init-config cannot be combined with --doctor",
        ),
        (
            &["--init-config", "query"][..],
            "--init-config takes no query terms",
        ),
        (
            &["--init-config", "--remote"][..],
            "--init-config cannot be combined",
        ),
        (
            &["--init-config", "--tui"][..],
            "--init-config cannot be combined",
        ),
        (
            &["--init-config", "--json"][..],
            "--init-config cannot be combined",
        ),
        (
            &["--init-config", "--browse"][..],
            "--init-config cannot be combined",
        ),
        (
            &["--init-config", "--limit", "10"][..],
            "--init-config cannot be combined",
        ),
        (&["--doctor", "query"][..], "--doctor takes no query terms"),
        (&["--doctor", "--tui"][..], "--doctor cannot be combined"),
        (&["--doctor", "--json"][..], "--doctor cannot be combined"),
        (&["--doctor", "--browse"][..], "--doctor cannot be combined"),
        (
            &["--doctor", "--grab", "1"][..],
            "--doctor cannot be combined",
        ),
        (
            &["--doctor", "--indexer", "idx"][..],
            "--doctor cannot be combined",
        ),
        (
            &["--doctor", "--limit", "10"][..],
            "--doctor cannot be combined",
        ),
    ] {
        let error =
            parse_args(["find-torrent"].into_iter().chain(args.iter().copied())).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{args:?}");
        assert!(error.use_stderr(), "{args:?}");
        assert!(error.to_string().contains(diagnostic), "{args:?}: {error}");
    }
}
