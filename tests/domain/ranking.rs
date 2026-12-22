use serde_json::json;
use time::Date;
use trova::models::*;
use trova::results::*;
use trova::titles::{KindFilter, TITLE_PARSE_CHARS};
fn row(title: &str) -> Release {
    Release::from_payload(&json!({"title":title,"seeders":50,"size":1_000_000_000u64,"indexer":"YTS","indexerId":2,"infoHash":title,"guid":format!("magnet:?xt=urn:btih:{title}")})).unwrap()
}
fn list() -> Filters {
    Filters {
        protocol_filter: ProtocolFilter::Any,
        sort_order: SortOrder::Prowlarr,
        min_seeders: 0.into(),
        ..Filters::default()
    }
}
fn view(rows: &[Release], f: &Filters) -> FilteredResults {
    filter_results(rows, f, Overlays::default())
}
#[test]
fn english_ranking_applies_only_when_requested() {
    let rows = [
        Release {
            seeders: Some(33.into()),
            ..row("Dune.Part.Two.2024.1080p.ITA.ENG-G66")
        },
        Release {
            seeders: Some(412.into()),
            ..row("Dune.Part.Two.2024.2160p.REMUX-FGT")
        },
        Release {
            seeders: Some(500.into()),
            ..row("Dune.Part.Two.2024.2160p.REMUX.FRENCH-GRP")
        },
    ];
    let mut f = Filters {
        sort_order: SortOrder::Quality,
        ..list()
    };
    assert_eq!(view(&rows, &f).kept, [2, 1, 0]);
    f.prefer_english = true;
    // Untagged English keeps its quality rank above ENG-tagged lower tiers,
    // while foreign-only audio sorts below English-compatible releases.
    assert_eq!(view(&rows, &f).kept, [1, 0, 2]);
}

#[test]
fn title_evidence_agrees_across_spellings_in_filters_and_ranking() {
    let rows = [
        "Show.S1E2.WEB-DL.FRENCH-GRP",
        "Show.S01E02.WEB-DL.FRENCH-GRP",
        "Show.S1E2.WEB-DL-GRP",
    ]
    .map(row);
    let english = view(
        &rows,
        &Filters {
            english_only: true,
            ..list()
        },
    );
    assert_eq!(english.kept, [2]);
    assert_eq!(english.count(ExclusionReason::English), 2);
    let ranked = Filters {
        sort_order: SortOrder::Quality,
        prefer_english: true,
        ..list()
    };
    assert_eq!(view(&rows, &ranked).kept, [2, 0, 1]);

    // Loose episodes are unknown, so neither kind filter may hide them.
    let rows = ["Show_S02_05_1080p", "Show.S02.05.1080p", "Show_S02_1080p"].map(row);
    for (kind, kept) in [
        (KindFilter::Packs, &[0, 1, 2][..]),
        (KindFilter::Episodes, &[0, 1]),
    ] {
        assert_eq!(view(&rows, &Filters { kind, ..list() }).kept, kept);
    }

    let rows = [
        "Show Season 11 - 5.1.1080p",
        "Show Seasons 5-11",
        "Show.Seasons.1-13.5.1",
        "Show.S01-S13.5.1",
        "Show.Seasons.1-8.5.1.1080p",
    ]
    .map(row);
    for (season, kept) in [(11, &[0, 1, 2, 3][..]), (7, &[1, 2, 3, 4])] {
        let filters = Filters {
            season: Some(season),
            ..list()
        };
        assert_eq!(view(&rows, &filters).kept, kept, "{season}");
    }
}

#[test]
fn resolution_sets_run_after_kind_and_before_library_and_cap() {
    use ExclusionReason::*;
    let rows = [
        "Fixture S01E01 1080p",
        "Fixture S01 untagged",
        "Fixture S01 4K",
        "Fixture S01 UHD",
        "Fixture S01 1080i",
        "Fixture S01 576p",
        "Fixture S01 480p",
        "Fixture S01 720p",
    ]
    .map(row);
    let mut f = list();
    assert_eq!(view(&rows, &f).kept, (0..8).collect::<Vec<_>>());
    f.kind = KindFilter::Packs;
    f.resolution = parse_resolution("2160p,1080p").unwrap();
    let result = filter_results(
        &rows,
        &f,
        Overlays {
            in_library: Some(&|r| r.title == rows[4].title),
            ..Overlays::default()
        },
    );
    assert_eq!(result.kept, [2, 3]);
    assert_eq!(result.unhidden, [2, 3, 4]);
    assert_eq!(
        (
            result.count(Kind),
            result.count(Resolution),
            result.count(Library)
        ),
        (1, 4, 1)
    );
    f.kind = KindFilter::All;
    f.resolution = parse_resolution("SD").unwrap();
    assert_eq!(view(&rows, &f).kept, [5, 6]);
    f.resolution = parse_resolution("1080p").unwrap();
    assert_eq!(view(&rows, &f).kept, [0, 4]);
    let rows = ["Fixture untagged", "Fixture 2160p", "Fixture 1080p"].map(row);
    let r = view(&rows, &f);
    assert_eq!(r.displayed(1), [2]);
    assert_eq!(r.count(Resolution), 2);
    assert_eq!(r.kept.len(), 1);
}

#[test]
fn deduplication_uses_content_not_display_name() {
    let (h1, h2) = ("AA".repeat(20), "BB".repeat(20));
    for (hash1, hash2, ids, duplicate) in [
        (
            Some(h1.to_owned()),
            Some(h2.clone()),
            (Some(1), Some(2)),
            false,
        ),
        (
            Some(h1.to_owned()),
            Some(h1.to_lowercase()),
            (Some(1), Some(2)),
            true,
        ),
        (Some(h1.to_owned()), Some(h2), (Some(1), Some(1)), false),
        (None, None, (Some(1), Some(2)), false),
        (None, None, (Some(1), Some(1)), true),
        (None, Some(h1), (Some(1), Some(1)), false),
        (None, None, (None, None), false),
    ] {
        let first = Release {
            guid: Some("shared-guid".into()),
            info_hash: hash1,
            indexer_id: ids.0.map(Magnitude::from),
            seeders: Some(10.into()),
            ..row("First Film")
        };
        let second = Release {
            info_hash: hash2,
            indexer_id: ids.1.map(Magnitude::from),
            seeders: Some(30.into()),
            ..first.clone()
        };
        let middle = Release {
            seeders: Some(20.into()),
            ..row("Middle Film")
        };
        let r = view(
            &[first, middle, second],
            &Filters {
                sort_order: SortOrder::Seeders,
                ..list()
            },
        );
        assert_eq!(r.kept, if duplicate { vec![2, 1] } else { vec![2, 1, 0] });
        assert_eq!(r.count(ExclusionReason::Duplicate), usize::from(duplicate));
    }
}

#[test]
fn choose_eligible_mirror_at_its_own_rank() {
    let foreign = Release {
        info_hash: Some("11".repeat(20)),
        ..row("Fixture.2024.2160p.ITA.Audio.ENG.Subs-GRP")
    };
    let eng = Release {
        info_hash: foreign.info_hash.clone(),
        ..row("Fixture.2024.1080p.ITA.ENG-GRP")
    };
    let rows = [foreign, eng];
    let f = Filters {
        english_only: true,
        sort_order: SortOrder::Quality,
        resolution: parse_resolution("1080p").unwrap(),
        ..list()
    };
    let r = view(&rows, &f);
    assert_eq!(r.displayed(1), [1]);
    assert_eq!(r.count(ExclusionReason::Duplicate), 1);
    assert_eq!(r.kept.len(), 1);
    assert_eq!(
        (
            r.count(ExclusionReason::Resolution),
            r.count(ExclusionReason::English)
        ),
        (0, 0)
    );
    let f = Filters {
        sort_order: SortOrder::Quality,
        ..list()
    };
    let r = filter_results(
        &rows,
        &f,
        Overlays {
            in_library: Some(&|r| r.title == rows[0].title),
            ..Overlays::default()
        },
    );
    assert_eq!(r.unhidden, [0]);
    assert_eq!(r.kept, [1]);
    assert_eq!(r.count(ExclusionReason::Library), 0);
    let better = Release {
        seeders: Some(50.into()),
        indexer_id: None,
        info_hash: Some("AA".repeat(20)),
        ..row("Fixture Film")
    };
    let usable = Release {
        seeders: Some(10.into()),
        indexer_id: Some(1.into()),
        info_hash: Some("aa".repeat(20)),
        ..better.clone()
    };
    let distinct = Release {
        seeders: Some(30.into()),
        guid: usable.guid.clone(),
        ..row("Other Film")
    };
    let rows = [better, usable, distinct];
    let f = Filters {
        sort_order: SortOrder::Seeders,
        ..list()
    };
    let r = view(&rows, &f);
    assert_eq!(r.displayed(3), [2, 1]);
    assert_eq!(r.count(ExclusionReason::Duplicate), 1);
}

#[test]
fn language_and_suspect_filters_apply_before_display_limit() {
    let rows = [
        "Fixture 2024 2160p HINDI-GRP",
        "Fixture 2024 1080p ENG-GRP",
        "Fixture 2024 720p DUAL-GRP",
        "Fixture 2024 720p-GRP",
    ]
    .map(row);
    assert_eq!(view(&rows, &list()).kept, [0, 1, 2, 3]);
    let r = view(
        &rows,
        &Filters {
            english_only: true,
            ..list()
        },
    );
    assert_eq!(r.kept, [1, 2, 3]);
    assert_eq!(r.displayed(1), [1]);
    assert_eq!(r.count(ExclusionReason::English), 1);
    assert_eq!(r.kept.len(), 3);
    let rows = [
        "Show S01E01 2160p WEB 7z",
        "Show S01E01 1080p WEB-GRP",
        "Show S01E02 720p WEB-GRP",
    ]
    .map(row);
    let today = time::macros::date!(2026 - 10 - 23);
    let r = filter_results(
        &rows,
        &Filters {
            sort_order: SortOrder::Quality,
            ..list()
        },
        Overlays {
            suspect: Some(&|r| suspicion(r, None, today)),
            ..Overlays::default()
        },
    );
    assert_eq!(r.displayed(1), [1]);
    assert_eq!(r.count(ExclusionReason::Suspect), 1);
    assert_eq!(r.kept.len(), 2);
    let prefix = format!(
        "{:.<w$}iso",
        "Fictional.2024.1080p.",
        w = TITLE_PARSE_CHARS - 3
    );
    assert_eq!(
        suspicion(&row(&(prefix.clone() + ".mkv")), None, today),
        None
    );
    let raw_title = prefix + ".mkv.[RAR]";
    let archive = row(&raw_title);
    assert_eq!(
        suspicion(&archive, None, today),
        Some(Suspicion::Archive("rar"))
    );
    assert_eq!(archive.title, raw_title);
}

#[test]
fn unaired_grace_does_not_claim_ownership_or_override_archive_evidence() {
    use trova::airdates::{Episode, ShowSchedule};
    let today = time::macros::date!(2026 - 10 - 29);
    let single = row("MobLand S02E07 Ace of Spades 1080p AMZN WEB-DL");
    let batch = [
        single.clone(),
        row("MobLand S02E07-E08 1080p WEB-DL"),
        row("MobLand S02E08 1080p WEB-DL"),
        row("MobLand S02E08 1080p rar"),
    ];
    for (day, hidden) in [(29, false), (30, false), (31, true)] {
        let date = Date::from_calendar_date(2026, time::Month::October, day).unwrap();
        let future = time::macros::date!(2026 - 11 - 06);
        let schedule = ShowSchedule::new(
            "MobLand",
            [(Episode::new(2, 7), date), (Episode::new(2, 8), future)].into(),
            None,
            Default::default(),
        );
        let suspect = |r: &Release| suspicion(r, Some(&schedule), today);
        let r = filter_results(
            &batch,
            &list(),
            Overlays {
                suspect: Some(&suspect),
                ..Default::default()
            },
        );
        assert_eq!(
            r.count(ExclusionReason::Suspect),
            if hidden { 4 } else { 2 }
        );
        assert_eq!(r.kept, if hidden { vec![] } else { vec![0, 1] });
        assert_eq!(
            r.flags[2].as_ref().unwrap().describe(),
            "unaired, airs 2026-11-06"
        );
        assert_eq!(r.flags[3], Some(Suspicion::Archive("rar")));
        assert_eq!(
            schedule
                .episode_coverage(today)
                .aired
                .contains(&Episode::new(2, 7)),
            day == 29
        );
    }
    assert_eq!(suspicion(&single, None, today), None);
}

#[test]
fn quality_ranking_prioritizes_genuine_rips_with_plausible_movie_sizes() {
    let gib = 1u64 << 30;
    let rows = [
        ("Ranked.2012.1080p.WEB-DL.x264-YTS", 900, 3 * gib),
        ("Ranked.2012.1080p.DVDScr.x264", 2000, 8 * gib),
        ("Ranked.2012.1080p.BluRay.x264", 40, 8 * gib),
        ("Ranked.2012.1080p.BluRay.x264-YTSomething", 100, 8 * gib),
        ("Ranked.2012.1080p.BluRay.x264-YIFYclone", 80, 8 * gib),
        ("Ranked.2012.1080p.BluRay.x264-YTS", 900, 8 * gib),
        ("Ranked.2012.1080p.REMUX.x264", 80, 12 * gib / 10),
        ("Ranked.S01E01.1080p.WEB-DL.x264", 20, 12 * gib / 10),
        ("Ranked.2012.2160p.REMUX.DV.P5.HDR.HEVC", 400, 40 * gib),
        ("Ranked.2012.2160p.REMUX.DV.HDR.HEVC", 15, 40 * gib),
        ("Ranked.2012.720p.BluRay.XviD", 500, 4 * gib),
        ("Ranked.2012.720p.BluRay.H.264", 12, 4 * gib),
    ]
    .map(|(t, n, b)| Release {
        seeders: Some(n.into()),
        size_bytes: Some(b.into()),
        ..row(t)
    });
    let f = Filters {
        sort_order: SortOrder::Quality,
        ..list()
    };
    let r = view(&rows, &f);
    let pos = |i| r.kept.iter().position(|v| *v == i).unwrap();
    for (x, y) in [(3, 2), (4, 2), (2, 5), (2, 0), (7, 6), (9, 8), (11, 10)] {
        assert!(pos(x) < pos(y), "{x} before {y}: {:?}", r.kept)
    }
    assert_eq!(r.kept[0], 9);
    assert_eq!(r.kept.last(), Some(&1));
    for label in ["FLAC", "Opus", "VVC"] {
        let base = row("Unranked.2023.1080p.BluRay");
        let other = row(&format!("{}.{}", base.title, label));
        assert_eq!(view(&[base.clone(), other.clone()], &f).kept, [0, 1]);
        assert_eq!(view(&[other, base], &f).kept, [0, 1]);
    }
}

#[test]
fn upscales_lose_only_within_their_resolution() {
    let rows = [
        ("Show.S01E01.1080p.BluRay.REMUX.DV.HDR.HEVC.Atmos-LOW", 999),
        (
            "South Park - S29E02 - Billionaire Weenietown - 2160p HDR - Ai Upscale -Mesc",
            900,
        ),
        (
            "Show.S01E01.2160p.WEB-DL.DV.HDR.HEVC.Atmos.AI.Upscale-GRP",
            900,
        ),
        (
            "Show.S01E01.2160p.WEB-DL.DV.HDR.HEVC.Atmos.AI-Upscaled-GRP",
            900,
        ),
        ("Show 2012 2160p WEB-DL DV HDR HEVC Atmos Upscaled-GRP", 900),
        ("Show.2012.2160p.WEB-DL.DV.HDR.HEVC.Atmos.UPSCALE-GRP", 900),
        ("Show.S01E01.2160p.WEBRip.x264-REAL", 5),
        ("Upscale.Living.2012.2160p.WEB-DL.HDR-GRP", 1),
        ("The Upscaled Man 2012 2160p WEB-DL HDR-GRP", 1),
        ("Show.2012.2160p.WEB-DL.HDR.x265-UPSCALERS", 1),
    ]
    .map(|(t, n)| Release {
        seeders: Some(n.into()),
        size_bytes: Some((20u64 << 30).into()),
        ..row(t)
    });
    let r = view(
        &rows,
        &Filters {
            sort_order: SortOrder::Quality,
            ..list()
        },
    );
    let mut named = r.kept[..3].to_vec();
    named.sort();
    assert_eq!(named, [7, 8, 9]);
    assert_eq!(r.kept[3], 6);
    let mut upscaled = r.kept[4..9].to_vec();
    upscaled.sort();
    assert_eq!(upscaled, [1, 2, 3, 4, 5]);
    assert_eq!(r.kept[9], 0);
}

#[test]
fn explicit_cli_defaults_win_over_configuration_even_at_builtin_values() {
    let empty = ConfigDefaults::default();
    let cfg = ConfigDefaults {
        min_seeders: Some(0.into()),
        max_size_bytes: Some(1.into()),
        resolution: Some(parse_resolution("720p").unwrap()),
        protocol_filter: Some(ProtocolFilter::Usenet),
        sort_order: Some(SortOrder::Title),
        english_only: Some(true),
        hide_suspect: Some(false),
        categories: Some(vec![2000.into()]),
        ..empty.clone()
    };
    let res = LaunchFilters::resolve(&empty, &cfg, false, false, None);
    let f = &res.filters;
    assert_eq!(
        (
            &f.min_seeders,
            f.max_size_bytes.as_ref(),
            f.protocol_filter,
            f.sort_order
        ),
        (
            &0.into(),
            Some(&1.into()),
            ProtocolFilter::Usenet,
            SortOrder::Title
        )
    );
    assert!(res.sort_explicit && f.english_only && !f.hide_suspect);
    assert_eq!(Some(&f.resolution), cfg.resolution.as_ref());
    assert_eq!(res.categories, Some(vec![2000.into()]));
    let flags = ConfigDefaults {
        min_seeders: Some(5.into()),
        max_size_bytes: Some((10u64 << 20).into()),
        resolution: Some(parse_resolution("1080p").unwrap()),
        protocol_filter: Some(ProtocolFilter::Torrent),
        sort_order: Some(SortOrder::Quality),
        english_only: Some(true),
        hide_suspect: Some(false),
        categories: Some(vec![5000.into()]),
        ..empty.clone()
    };
    assert_eq!(
        LaunchFilters::resolve(&flags, &cfg, false, false, None),
        LaunchFilters::resolve(&flags, &empty, false, false, None)
    );
    let cfg = ConfigDefaults {
        protocol_filter: Some(ProtocolFilter::Usenet),
        ..empty.clone()
    };
    for browse in [false, true] {
        let res = LaunchFilters::resolve(&empty, &cfg, browse, false, None);
        assert_eq!(res.filters.sort_order, SortOrder::Newest);
        assert!(!res.sort_explicit);
        let flags = ConfigDefaults {
            protocol_filter: Some(ProtocolFilter::Torrent),
            ..empty.clone()
        };
        assert_eq!(
            LaunchFilters::resolve(&flags, &cfg, browse, false, None),
            LaunchFilters::resolve(&flags, &empty, browse, false, None)
        );
        let flags = ConfigDefaults {
            sort_order: Some(SortOrder::Title),
            ..empty.clone()
        };
        let res = LaunchFilters::resolve(&flags, &cfg, browse, false, None);
        assert_eq!(
            (
                res.filters.protocol_filter,
                res.filters.sort_order,
                res.sort_explicit
            ),
            (ProtocolFilter::Usenet, SortOrder::Title, true)
        );
    }
    assert!(
        LaunchFilters::resolve(&empty, &empty, false, true, None)
            .filters
            .english_only
    );
    assert!(
        !LaunchFilters::resolve(&empty, &empty, false, false, None)
            .filters
            .english_only
    );
}

#[test]
fn default_shared_view_has_no_season_filter() {
    let rows = [
        "Fixture Show S11E01",
        "Fixture Show S12E01",
        "Fixture Show S13E01",
        "Fixture Show Complete",
    ]
    .map(row);
    assert_eq!(view(&rows, &list()).kept, [0, 1, 2, 3]);
}

#[test]
fn unknown_sizes_and_seeders_are_not_zero() {
    let rows = [
        Release {
            seeders: None,
            ..row("a")
        },
        Release {
            seeders: Some(0.into()),
            ..row("b")
        },
        Release {
            size_bytes: None,
            protocol: ReleaseProtocol::Usenet,
            seeders: Some(0.into()),
            ..row("c")
        },
        row("d"),
    ];
    let f = Filters {
        min_seeders: 5.into(),
        max_size_bytes: Some(2_000_000_000.into()),
        ..list()
    };
    let r = view(&rows, &f);
    assert_eq!(r.kept, [0, 3]);
    assert_eq!(
        (
            r.count(ExclusionReason::Seeders),
            r.count(ExclusionReason::Size)
        ),
        (1, 1)
    );
    let r = view(
        &rows,
        &Filters {
            sort_order: SortOrder::Seeders,
            ..list()
        },
    );
    assert_eq!(r.kept, [3, 1, 2, 0]);
}
