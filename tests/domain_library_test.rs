use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use tempfile::tempdir;
use time::Date;
use trova::airdates::{Episode, ShowSchedule, lookup_show};
use trova::formatting::{self, StatusCache, cell_len, library_counts};
use trova::library::{
    EpisodeIndex, LibraryIndex, LibraryRoots, LibraryScan, ReleaseCoverage, episode_progress,
    release_coverage, scan_libraries,
};
use trova::models::Release;

fn date(year: i32, month: u8, day: u8) -> Date {
    Date::from_calendar_date(year, month.try_into().unwrap(), day).unwrap()
}

fn today() -> Date {
    date(2026, 10, 23)
}

fn aired() -> Date {
    date(2026, 10, 20)
}

fn episode_set(pairs: impl IntoIterator<Item = (u32, u32)>) -> BTreeSet<Episode> {
    pairs.into_iter().map(|(s, n)| Episode::new(s, n)).collect()
}

fn schedule(
    name: &str,
    dates: impl IntoIterator<Item = ((u32, u32), Date)>,
    status: Option<&str>,
    known: impl IntoIterator<Item = (u32, u32)>,
) -> ShowSchedule {
    ShowSchedule::new(
        name,
        dates
            .into_iter()
            .map(|((s, n), day)| (Episode::new(s, n), day))
            .collect(),
        status.map(str::to_owned),
        episode_set(known),
    )
}

fn touch(root: &Path, relative: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    File::create(path).unwrap();
}

fn own(root: &Path, name: &str, episodes: impl IntoIterator<Item = (u32, u32)>) {
    for (season, episode) in episodes {
        // Folder supplies the canonical name, never the name in the filename.
        touch(
            root,
            &format!("{name}/Season {season:02}/Different.Name.S{season:02}E{episode:02}.MKV"),
        );
    }
}

fn tv(root: &Path) -> LibraryScan {
    LibraryScan::new(None, Some(EpisodeIndex::scan(root).unwrap()))
}

fn show_status(library: &LibraryScan, schedule: &ShowSchedule, width: usize) -> Arc<str> {
    formatting::show_status(library, Some(schedule), today(), width).unwrap()
}

#[test]
fn show_library_status() {
    for (owned, status, width, expected) in [
        (
            &[1, 2, 3, 4][..],
            Some("Ended"),
            160,
            "library complete: 4 of 4 aired · ended",
        ),
        (&[1, 2, 3, 4], None, 160, "library complete: 4 of 4 aired"),
        (&[1, 2, 3], None, 160, "new: S01E04 (aired 2026-10-20)"),
        (
            &[4],
            None,
            160,
            "missing 3: S01E01–E03 (latest aired 2026-10-20)",
        ),
        (&[], None, 160, "not in library · 4 aired"),
        (&[0], None, 160, "not in library · 4 aired"),
        (
            &[1, 3],
            None,
            75,
            "missing 2: S01E02, S01E04 (latest aired 2026-10-20)",
        ),
    ] {
        let root = tempdir().unwrap();
        own(
            root.path(),
            "VisionQuest",
            owned.iter().map(|&n| if n == 0 { (0, 1) } else { (1, n) }),
        );
        let library = tv(root.path());
        let schedule = schedule(
            "VisionQuest",
            (1..=4).map(|n| ((1, n), aired())),
            status,
            [],
        );
        assert_eq!(
            &*show_status(&library, &schedule, width),
            format!("VisionQuest · {expected}")
        );
        assert_eq!(
            formatting::show_status(&library, None, today(), width),
            None
        );
        assert_eq!(
            formatting::show_status(&LibraryScan::default(), Some(&schedule), today(), width),
            None
        );
    }
}

#[test]
fn pack_library_coverage() {
    for (title, owned, matched) in [
        ("VisionQuest S01-S02 1080p", &[1, 2][..], true),
        ("VisionQuest S01-S02 1080p", &[1], false),
        ("VisionQuest S01 1080p", &[1], true),
        ("VisionQuest S03 1080p", &[1, 2], false),
        ("VisionQuest Complete Series 1080p", &[1, 2], false),
        ("VisionQuest S01 Episodes 1-2", &[1, 2], false),
        ("Other VisionQuest S01 1080p", &[1, 2], false),
        ("VisionQuest S01 Part 1 1080p", &[1, 2], false),
        ("VisionQuest S01 Vol.2 1080p", &[1, 2], false),
        ("VisionQuest S01 + Specials", &[1, 2], false),
        ("VisionQuest S01.Extras", &[1, 2], false),
        ("VisionQuest S01.Bonus.Features", &[1, 2], false),
        ("VisionQuest S01.Featurettes", &[1, 2], false),
        ("VisionQuest Origins S01", &[1, 2], false),
        ("VisionQuest : Season 04", &[1, 2, 4], true),
        ("VisionQuest Season.2.Pt.1", &[1, 2], false),
        ("VisionQuest S02.Cour.1", &[1, 2], false),
        ("VisionQuest S02.Disc.1", &[1, 2], false),
        ("VisionQuest S02.Disk1", &[1, 2], false),
        ("VisionQuest S02 [01-05]", &[1, 2], false),
        ("VisionQuest S02.Batch.1-6", &[1, 2], false),
        ("VisionQuest S02.First.Half", &[1, 2], false),
        ("VisionQuest S02 01-05", &[1, 2], false),
        (
            "Breaking.Bad.S01-S05.+.El.Camino.1080p.BluRay.x264",
            &[1, 2, 3, 4, 5],
            false,
        ),
        (
            "Breaking Bad S01 + Better Call Saul S01",
            &[1, 2, 3, 4, 5],
            false,
        ),
        (
            "Breaking Bad S01-S05 + Movie 1080p",
            &[1, 2, 3, 4, 5],
            false,
        ),
        ("Breaking Bad S01 + Webisodes", &[1], false),
        ("Breaking Bad S01 + Unaired Pilot", &[1], false),
        ("Breaking Bad S01 + Commentary", &[1], false),
        ("Breaking Bad S01 + Shorts", &[1], false),
        ("Breaking Bad S01 + Gag Reel", &[1], false),
        ("Breaking Bad S01 Minisodes", &[1], false),
        ("Breaking Bad S01 & Halt and Catch Fire S01", &[1], false),
        ("Breaking Bad S01 and El Camino", &[1], false),
        ("Twin Peaks S01-S02 + Fire Walk With Me", &[1, 2], false),
        ("Breaking Bad S01 Commentary", &[1], false),
        ("Breaking Bad S01 Film", &[1], false),
        ("Breaking Bad S01 Movie", &[1], false),
        ("Breaking Bad S01 Webisodes", &[1], false),
        ("Breaking Bad S01 Pilot", &[1], false),
        ("Breaking Bad S01 Shorts", &[1], false),
        ("Breaking Bad S01 Gag Reel", &[1], false),
        ("Breaking Bad S01 Better Call Saul S01", &[1], false),
        ("Mr.Robot.S01-4.S01-04.COMPLETE.10bit", &[1, 2, 3, 4], true),
        (
            "Mr. Robot : Season 04 S04 [2019] COMPLETE HD MA Kira [SEV]",
            &[4],
            true,
        ),
        ("Mr Robot S01 [i_c]", &[1], true),
        ("Mr.Robot.S03.COMPLETE.10bit.2CH-PSA", &[3], true),
        (
            "Breaking Bad S01-S05 Plus El Camino",
            &[1, 2, 3, 4, 5],
            false,
        ),
        ("Mr Robot S01 Including El Camino", &[1], false),
        ("Mr Robot S01 incl El Camino", &[1], false),
        ("Mr Robot S01 with El Camino", &[1], false),
        ("Mr Robot S01 OST", &[1], false),
        ("Mr Robot S01 Soundtrack", &[1], false),
        ("Mr.Robot.S01.2160p.WEB-DL.DDP5.1.HDR10+.H.265", &[1], true),
        ("Mr.Robot.S01.2160p.WEB-DL.DD+ 5.1.H.265", &[1], true),
        ("Mr.Robot.S01.2160p.WEB-DL.DDP5.1.H.265", &[1], true),
        ("Mr.Robot.S01.2160p.WEB-DL.DDP+ 5.1.H.265", &[1], true),
        ("Mr Robot Seasons 1 & 2", &[1, 2], true),
        ("Mr Robot Season 1 & 2 Complete", &[1, 2], true),
        ("Mr Robot S01 & S02", &[1, 2], true),
        ("Mr Robot Seasons 1 and 2", &[1, 2], true),
        ("Mr Robot S01 and S02", &[1, 2], true),
        ("Mr Robot S01 PT-BR 1080p", &[1], true),
        ("Mr Robot S01 pt1 1080p", &[1], false),
    ] {
        let name = if title.starts_with("Breaking") {
            "Breaking Bad"
        } else if title.starts_with("Twin") {
            "Twin Peaks"
        } else if title.starts_with("Mr") {
            "Mr Robot"
        } else {
            "VisionQuest"
        };
        let root = tempdir().unwrap();
        own(root.path(), name, owned.iter().map(|&s| (s, 1)));
        let library = tv(root.path());
        let schedule = schedule(name, (1..=5).map(|s| ((s, 1), aired())), Some("Ended"), []);
        assert_eq!(
            library
                .match_title(title, Some(&schedule), Some(today()))
                .is_some(),
            matched,
            "{title} with {owned:?}"
        );
        assert_eq!(library.match_title(title, None, None), None, "{title}");
        assert!(Arc::ptr_eq(
            &schedule.episode_coverage(today()),
            &schedule.episode_coverage(today())
        ));
    }
}

#[test]
fn pack_with_undated_or_future_episode_stays_visible() {
    let root = tempdir().unwrap();
    own(root.path(), "VisionQuest", [(1, 1), (1, 2)]);
    let library = tv(root.path());
    let future = date(2026, 10, 29);
    for airdate in [None, Some(future)] {
        let schedule = schedule(
            "VisionQuest",
            [((1, 1), aired())]
                .into_iter()
                .chain(airdate.map(|day| ((1, 2), day))),
            None,
            [(1, 1), (1, 2)],
        );
        assert_eq!(
            library.match_title("VisionQuest S01", Some(&schedule), Some(today())),
            None
        );
        assert!(
            !schedule
                .episode_coverage(today())
                .complete_seasons
                .contains_key(&1u64.into())
        );
        assert_eq!(
            library
                .match_title("VisionQuest S01", Some(&schedule), Some(future))
                .as_deref(),
            airdate.map(|_| "VisionQuest - S01 (complete)")
        );
    }
}

#[test]
fn season_coverage_ignores_audio_layouts_and_loose_episodes() {
    for (title, expected) in [
        ("Show Season 11 - 5.1", Some(&[11][..])),
        ("Show Season 11, 5.1ch 1080p", Some(&[11])),
        ("Show Season 11 S11 - 5.1", Some(&[11])),
        ("Show Seasons 1-3 - 5.1", Some(&[1, 2, 3])),
        ("Show.Seasons.1-3.5.1.1080p", Some(&[1, 2, 3])),
        ("Show.S01-S03.5.1.1080p", Some(&[1, 2, 3])),
        ("Show.Seasons.10-13.5.1", Some(&[10, 11, 12, 13])),
        ("Show Season 11 - 5.1.1080p.WEB-DL", Some(&[11])),
        ("Show.S02.5.6CH.1080p", None),
        ("Show_S02_1080p", Some(&[2])),
        ("Show_S02_05_1080p", None),
        ("Show.S02.05.1080p", None),
    ] {
        assert_eq!(
            release_coverage(title),
            expected.map(|seasons| ReleaseCoverage::Seasons {
                tokens: vec!["show".to_owned()],
                seasons: seasons.iter().copied().collect(),
            }),
            "{title}"
        );
    }

    let root = tempdir().unwrap();
    own(root.path(), "Show", [(2, 1), (11, 1)]);
    let library = tv(root.path());
    let schedule = schedule(
        "Show",
        [((2, 1), aired()), ((5, 1), aired()), ((11, 1), aired())],
        Some("Ended"),
        [],
    );
    for (title, expected) in [
        ("Show Season 11 - 5.1", Some("Show - S11 (complete)")),
        ("Show_S02_1080p", Some("Show - S02 (complete)")),
        ("Show_S02_05_1080p", None),
        // Owning the first season of a range never owns the range.
        ("Show.Seasons.2-11.5.1", None),
        ("Show.Seasons.2-5.5.1.1080p", None),
        ("Show.S02-S11.5.1", None),
        ("Show.S02.5.6CH.1080p", None),
    ] {
        assert_eq!(
            library
                .match_title(title, Some(&schedule), Some(today()))
                .as_deref(),
            expected,
            "{title}"
        );
    }
}

#[test]
fn numbered_films_still_match_the_movie_index() {
    let root = tempdir().unwrap();
    for name in [
        "Star Wars Episode 1 The Phantom Menace (1999)",
        "The 4th Season (2021)",
        "Garden Club (2021)",
    ] {
        fs::create_dir(root.path().join(name)).unwrap();
    }
    let library = LibraryScan::new(LibraryIndex::scan(root.path()), None);
    for (title, expected) in [
        (
            "Star.Wars.Episode.1.The.Phantom.Menace.1999.1080p",
            "Star Wars Episode 1 The Phantom Menace (1999)",
        ),
        ("The.4th.Season.2021.1080p", "The 4th Season (2021)"),
        ("Garden_Club_2021_1080p_5.1", "Garden Club (2021)"),
        ("Garden.Club.2021.1080p.x264-E1", "Garden Club (2021)"),
    ] {
        assert_eq!(
            library.match_title(title, None, None).as_deref(),
            Some(expected),
            "{title}"
        );
    }
}

#[test]
fn tv_releases_never_fall_back_to_the_movie_index() {
    let root = tempdir().unwrap();
    let movies = root.path().join("Movies");
    let episodes = root.path().join("TV Shows");
    fs::create_dir_all(movies.join("Garden Club (2021)")).unwrap();
    fs::create_dir(&episodes).unwrap();
    let schedule = schedule("Garden Club (2021)", [((1, 1), aired())], Some("Ended"), []);
    for episodes in [EpisodeIndex::scan(&episodes), None] {
        let library = LibraryScan::new(LibraryIndex::scan(&movies), episodes);
        for (title, expected) in [
            ("Garden.Club.2021.1080p", Some("Garden Club (2021)")),
            ("Garden.Club.2021.S01", None),
            ("Garden.Club.2021.S01+Extras", None),
            ("Garden.Club.2021.Complete.Series", None),
            ("Garden.Club.2021.S01E01", None),
            ("Garden.Club.2021.S01E01+E02", None),
            ("Garden.Club.2021.S01E1234", None),
            ("Garden.Club.2021.Season.1.Episode.5.1080p", None),
            ("Garden_Club_2021_Season_1_Episode_5_1080p", None),
            ("Garden.Club.2021.S01.05.1080p", None),
            ("Garden_Club_2021_S01_05_1080p", None),
            ("Garden.Club.2021.S01.E05.1080p", None),
            ("Garden.Club.2021.2nd.Season.05.1080p", None),
            ("Garden_Club_2021_2nd_Season_Episode_5", None),
        ] {
            assert_eq!(
                library
                    .match_title(title, Some(&schedule), Some(today()))
                    .as_deref(),
                expected,
                "{title}"
            );
            assert_eq!(
                library.match_title(title, None, None).as_deref(),
                expected,
                "{title}"
            );
        }
    }
}

#[test]
fn next_aired_crosses_seasons_without_queuing_backlog_specials_or_future() {
    let future = date(2026, 12, 10);
    let dates = [
        ((0, 8), aired()),
        ((1, 1), aired()),
        ((1, 2), aired()),
        ((1, 3), aired()),
        ((2, 1), aired()),
        ((2, 2), future),
        ((3, 1), future),
    ];
    for (status, ready) in [
        (Some("Running"), Some(Episode::new(2, 1))),
        (Some("Ended"), None),
        (None, None),
    ] {
        let schedule = schedule("Fixture", dates, status, [(2, 3)]);
        let progress = episode_progress(&schedule, &episode_set([(1, 1), (1, 3)]), today());
        assert_eq!(progress.ready, ready);
        assert_eq!(progress.backlog, [Episode::new(1, 2)]);
        assert_eq!(progress.missing, episode_set([(1, 2), (2, 1)]));
        assert_eq!(
            progress.upcoming,
            [(future, Episode::new(2, 2)), (future, Episode::new(3, 1))]
        );
        assert_eq!(progress.future(), Some(&(future, Episode::new(2, 2))));
        assert!(progress.dates_incomplete);
        // Direct callers may include specials in their inventory. They count as an
        // owned frontier, but a special can never itself be a missing or ready episode.
        let specials = episode_progress(&schedule, &episode_set([(0, 8)]), today());
        assert_eq!(
            specials.ready,
            (status == Some("Running")).then(|| Episode::new(1, 1))
        );
        assert!(specials.backlog.is_empty());
        assert_eq!(
            episode_progress(&schedule, &BTreeSet::new(), today()).ready,
            None
        );
    }
}

#[test]
fn unknown_episode_dates_never_claim_a_complete_library() {
    let root = tempdir().unwrap();
    own(root.path(), "Fixture", [(1, 1)]);
    let library = tv(root.path());
    let known = [(1, 1), (1, 2)];
    let unknown = schedule("Fixture", [], None, known);
    assert_eq!(
        &*show_status(&library, &unknown, 120),
        "Fixture · episode dates unavailable"
    );
    let future = schedule("Fixture", [((1, 1), date(2026, 12, 10))], None, known);
    assert_eq!(
        &*show_status(&library, &future, 120),
        "Fixture · no known episodes aired · next S01E01 2026-12-10"
    );
    let partial = schedule("Fixture", [((1, 1), aired())], None, known);
    assert_eq!(
        &*show_status(&library, &partial, 120),
        "Fixture · 1 of 1 known aired · other dates unknown"
    );
}

#[test]
fn status_compresses_seasons_and_omits_episodes_not_groups() {
    let root = tempdir().unwrap();
    own(
        root.path(),
        "VisionQuest",
        (1..=13).step_by(2).map(|n| (1, n)),
    );
    own(root.path(), "Mr Robot", (1..=30).step_by(2).map(|n| (1, n)));
    let library = tv(root.path());
    let dates = (1..=13)
        .map(|n| ((1, n), aired()))
        .chain((1..=12).map(|n| ((2, n), aired())))
        .chain([((0, 1), aired())]);
    let visionquest = schedule("VisionQuest", dates.clone(), None, []);
    let full = show_status(&library, &visionquest, 300);
    assert!(full.contains("missing 18:") && full.contains("S02 (all 12)"));
    let fitted = show_status(&library, &visionquest, 90);
    assert_eq!(
        &*fitted,
        "VisionQuest · missing 18: S01E02, S01E04, S01E06, +15 more (latest aired 2026-10-20)"
    );
    assert!(cell_len(&fitted) <= 90);
    assert_eq!(
        &*show_status(&library, &visionquest, 24),
        "VisionQuest · missing 18"
    );
    let robot = schedule(
        "Mr Robot",
        (1..=30).map(|n| ((1, n), aired())),
        Some("Ended"),
        [],
    );
    for (width, labels) in [
        (65, "S01E02, S01E04, S01E06, +12 more"),
        (72, "S01E02, S01E04, S01E06, S01E08, +11 more"),
    ] {
        assert_eq!(
            &*show_status(&library, &robot, width),
            format!("Mr Robot · missing 15: {labels} · ended")
        );
    }
    let dated = schedule(
        "VisionQuest",
        [((1, 1), date(2026, 10, 22)), ((1, 2), aired())],
        None,
        [],
    );
    assert!(show_status(&library, &dated, 100).ends_with("(latest aired 2026-10-20)"));
    let upcoming = schedule(
        "VisionQuest",
        dates.chain([((0, 2), date(2026, 10, 24)), ((3, 1), date(2026, 10, 29))]),
        Some("Ended"),
        [],
    );
    let full = show_status(&library, &upcoming, 300);
    assert!(full.ends_with(" · next S03E01 2026-10-29") && !full.contains("ended"));
}

#[path = "support/width.rs"]
mod width;

#[test]
fn status_measures_emoji_names_in_rich_cells() {
    if width::rerun_for_latest("status_measures_emoji_names_in_rich_cells") {
        return;
    }
    let root = tempdir().unwrap();
    own(root.path(), "Fam", [(1, 1)]);
    let library = tv(root.path());
    // Skin-tone modifiers take no cells; sanitizing turns each joiner into a space.
    let show = schedule(
        "Fam 👍🏽🏽🏽 👨\u{200d}👩\u{200d}👧",
        [1, 2, 3, 5].map(|n| ((1, n), aired())),
        None,
        [],
    );
    // Expected rows come from the Python version at each fitting boundary.
    let name = "Fam 👍🏽🏽🏽 👨 👩 👧";
    for (width, expected) in [
        (7, "Fam 👍🏽🏽🏽…".to_owned()),
        (40, format!("{name} · new 3")),
        (41, format!("{name} · new: S01E02–E03, S01E05")),
        (59, format!("{name} · new: S01E02–E03, S01E05")),
        (
            60,
            format!("{name} · new: S01E02–E03, S01E05 (aired 2026-10-20)"),
        ),
    ] {
        assert_eq!(
            *show_status(&library, &show, width),
            *expected,
            "width {width}"
        );
    }
}

#[test]
fn status_fits_terminal_cells_and_sanitizes_the_schedule_name() {
    let root = tempdir().unwrap();
    own(root.path(), "星空", [(1, 1)]);
    let library = tv(root.path());
    let show = schedule(
        "星空\u{1b}",
        [((1, 1), aired()), ((1, 2), aired())],
        None,
        [],
    );
    assert_eq!(&*show_status(&library, &show, 20), "星空 · new: S01E02");
    assert_eq!(&*show_status(&library, &show, 15), "星空 · new 1");
    for width in 0..=12 {
        let fitted = show_status(&library, &show, width);
        assert!(cell_len(&fitted) <= width);
        assert!(!fitted.contains('\u{1b}'));
    }
}

#[test]
fn status_cache_tracks_day_width_schedule_and_library_snapshot() {
    let root = tempdir().unwrap();
    own(root.path(), "VisionQuest", [(1, 1)]);
    let library = Arc::new(tv(root.path()));
    let mut cache = StatusCache::default();
    let old = schedule("VisionQuest", [((1, 1), aired())], None, []);
    let cached = cache.render(&library, Some(&old), today(), 80).unwrap();
    assert!(Arc::ptr_eq(
        &cached,
        &cache
            .render(&library, Some(&old.clone()), today(), 80)
            .unwrap()
    ));
    let resized = cache.render(&library, Some(&old), today(), 120).unwrap();
    assert!(!Arc::ptr_eq(&cached, &resized));
    let weak_cached = Arc::downgrade(&cached);
    let weak_resized = Arc::downgrade(&resized);
    drop((cached, resized));
    let new = schedule(
        "VisionQuest",
        [((1, 1), aired()), ((1, 2), date(2026, 10, 24))],
        None,
        [],
    );
    let latest = cache.render(&library, Some(&new), today(), 80).unwrap();
    assert!(latest.contains("library complete: 1 of 1 aired · next S01E02"));
    assert!(weak_cached.upgrade().is_none() && weak_resized.upgrade().is_none());
    let tomorrow = date(2026, 10, 24);
    assert!(
        cache
            .render(&library, Some(&new), tomorrow, 80)
            .unwrap()
            .contains("new: S01E02")
    );
    own(root.path(), "VisionQuest", [(1, 2)]);
    assert!(
        cache
            .render(&Arc::new(tv(root.path())), Some(&new), tomorrow, 80)
            .unwrap()
            .contains("library complete: 2 of 2 aired")
    );
    let weak_latest = Arc::downgrade(&latest);
    drop(latest);
    assert_eq!(cache.render(&library, None, today(), 80), None);
    assert!(weak_latest.upgrade().is_none());
}

#[test]
fn large_show_reuses_coverage_and_fitted_text_on_repeated_reads() {
    let root = tempdir().unwrap();
    let episodes = (1..=60).flat_map(|s| (1..=250).map(move |e| (s, e)));
    own(
        root.path(),
        "Daily Show",
        episodes.clone().filter(|&(_, e)| e % 2 == 1),
    );
    let library = Arc::new(tv(root.path()));
    let mut cache = StatusCache::default();
    let schedule = schedule(
        "Daily Show",
        episodes.map(|ep| (ep, aired())),
        Some("Ended"),
        [],
    );
    let coverage = schedule.episode_coverage(today());
    assert_eq!(coverage.aired.len(), 15_000);
    assert_eq!(coverage.complete_seasons.len(), 60);
    assert_eq!(library_counts(&library).as_deref(), Some("7,500 episodes"));
    let fitted = cache
        .render(&library, Some(&schedule), today(), 100)
        .unwrap();
    assert!(fitted.starts_with("Daily Show · missing 7500:") && fitted.contains('+'));
    assert!(cell_len(&fitted) <= 100);
    for _ in 0..100 {
        assert!(Arc::ptr_eq(
            &fitted,
            &cache
                .render(&library, Some(&schedule), today(), 100)
                .unwrap()
        ));
        assert!(Arc::ptr_eq(&coverage, &schedule.episode_coverage(today())));
    }
    assert_ne!(
        fitted,
        cache
            .render(&library, Some(&schedule), today(), 120)
            .unwrap()
    );
}

#[test]
fn unaired_checks_only_whole_known_future_episodes() {
    let schedule = schedule(
        "VisionQuest",
        [
            ((1, 4), aired()),
            ((1, 5), date(2026, 10, 27)),
            ((1, 6), today()),
            ((1, 7), date(2026, 10, 30)),
            ((1, 8), date(2026, 10, 29)),
        ],
        None,
        [(1, 9)],
    );
    assert_eq!(
        schedule.unaired("VisionQuest S01E05 Firewall CAKES", today()),
        Some(date(2026, 10, 27))
    );
    for day in [26, 27] {
        assert_eq!(
            schedule.unaired("VisionQuest S01E05 x", date(2026, 10, day)),
            None
        );
    }
    for title in [
        "VisionQuest S01E04 Rewind 1080p",
        "VisionQuest S01E06 1080p",
        "VisionQuest S01E09 1080p",
        "VisionQuest S01E10 1080p",
        "VisionQuest S01 1080p WEB",
        "VisionQuest S01E04-E05 1080p",
        "VisionQuest S01E08-E09 1080p",
        "VisionQuest Redux S01E05 1080p",
        "VisionQuest S01E05.S01E04 1080p",
    ] {
        assert_eq!(schedule.unaired(title, today()), None, "{title}");
    }
    assert_eq!(
        schedule.unaired("VisionQuest S01E05-E05 1080p", today()),
        Some(date(2026, 10, 27))
    );
    assert_eq!(
        schedule.unaired("VisionQuest S01E07-E08 1080p", today()),
        Some(date(2026, 10, 29))
    );
    assert_eq!(
        schedule.unaired("VisionQuest S01E07 1080p", Date::MAX),
        None
    );
}

#[test]
fn grace_day_is_not_aired_coverage() {
    let today = date(2026, 10, 29);
    for (day, hidden) in [(29, false), (30, false), (31, true)] {
        let schedule = schedule("MobLand", [((2, 7), date(2026, 10, day))], None, []);
        let title = "MobLand S02E07 Ace of Spades 1080p AMZN WEB-DL";
        assert_eq!(schedule.unaired(title, today).is_some(), hidden);
        assert_eq!(
            schedule
                .episode_coverage(today)
                .aired
                .contains(&Episode::new(2, 7)),
            day == 29
        );
    }
    let schedule = schedule(
        "MobLand",
        [((2, 7), date(2026, 10, 30)), ((2, 8), date(2026, 11, 6))],
        None,
        [],
    );
    assert_eq!(
        schedule.unaired("MobLand S02E07-E08 1080p WEB-DL", today),
        None
    );
    assert!(
        schedule
            .unaired("MobLand S02E08 1080p WEB-DL", today)
            .is_some()
    );
}

#[test]
fn bare_trailing_episode_markers_prevent_unaired_and_owned_flags() {
    let schedule = schedule(
        "VisionQuest",
        [((1, 4), aired()), ((1, 5), date(2026, 10, 27))],
        None,
        [],
    );
    let root = tempdir().unwrap();
    touch(
        root.path(),
        "VisionQuest/Season 01/VisionQuest - S01E05.mkv",
    );
    let index = EpisodeIndex::scan(root.path()).unwrap();
    for suffix in [
        "+E04 1080p",
        " & E04 1080p",
        " & E04v2 1080p",
        "+E04v2 1080p",
        "+E04x265-GRP",
        " & E04A 1080p",
        " & E04.1080p",
    ] {
        let title = format!("VisionQuest S01E05{suffix}");
        assert_eq!(schedule.unaired(&title, today()), None, "{title}");
        assert_eq!(index.match_title(&title), None, "{title}");
    }
    for suffix in [" 1080p", "v2 1080p", "x265-GRP"] {
        let title = format!("VisionQuest S01E05{suffix}");
        assert!(schedule.unaired(&title, today()).is_some(), "{title}");
        assert_eq!(
            index.match_title(&title).as_deref(),
            Some("VisionQuest - S01E05"),
            "{title}"
        );
    }
}

#[test]
fn lookup_show_names_a_show_only_for_tv_queries() {
    let vq = Release::from_payload(&json!({"title": "VisionQuest S01E05 Firewall CAKES"})).unwrap();
    let film = Release::from_payload(&json!({"title": "The.Avengers.2012.1080p"})).unwrap();
    for query in ["VisionQuest S01E05", "VisionQuest season 1"] {
        assert_eq!(lookup_show(query, &[]).as_deref(), Some("VisionQuest"));
    }
    assert_eq!(lookup_show("VisionQuest", &[]), None);
    let vq = [vq];
    assert_eq!(
        lookup_show("  VisionQuest  ", &vq).as_deref(),
        Some("VisionQuest")
    );
    assert_eq!(lookup_show("Vision", &vq), None);
    assert_eq!(lookup_show("the avengers 2012", &[film]), None);
    assert_eq!(lookup_show("", &vq), None);
}

#[test]
fn movie_index_preserves_first_folder_and_immediate_year() {
    let root = tempdir().unwrap();
    for folder in [
        "It (2017)",
        "The It (2017)",
        "It! (2017)",
        "Other (2017)",
        "Ame\u{301}lie (2012)",
        "Not canonical 2017",
        "! (2022)",
    ] {
        fs::create_dir(root.path().join(folder)).unwrap();
    }
    touch(root.path(), "File Only (2017)");
    let index = LibraryIndex::scan(root.path()).unwrap();
    for (title, expected) in [
        ("The It 2017 Other 2017", Some("It (2017)")),
        ("It Extended 2017", None),
        ("It Extended It 2017", Some("It (2017)")),
        ("Other 2017 It 2017", Some("It (2017)")),
        ("Amélie.2012.REMUX", Some("Ame\u{301}lie (2012)")),
        ("It Chapter Two 2019", None),
        ("The.2017.It", None),
        ("Italy.2017", None),
        ("File Only 2017", None),
        ("Not canonical 2017", None),
        ("Something.2022", None),
    ] {
        assert_eq!(index.match_title(title), expected, "{title}");
    }
}

#[test]
fn tv_scan_bounds_depth_and_uses_folder_name_and_complete_episode_evidence() {
    let root = tempdir().unwrap();
    for file in [
        "Fixture Show/Season 01/Fixture Show - S01E01.mkv",
        "Fixture Show/Season 02/Fixture Show - S02E01-E02.mkv",
        "Loose Show/Someone.Else.S01E01.MP4",
        "Fixture Show/Screens/Fixture Show - S01E05.jpg",
        "Fixture Show/Season 01/behind the scenes.mkv",
        "Fixture Show/Screens/Archive/Fixture Show - S09E09.mkv",
        "Fixture Show/Season 01/Fixture Show - S01E04E06.mkv",
        "Part Show/Season 01/Part Show - S01E01A.mkv",
        "Ver Show/Season 01/Ver Show - S01E01v2.mkv",
        ".Hidden/Hidden S01E01.mkv",
        "!!!/Title Without Tokens S01E01.mkv",
        "Show at Root S01E01.mkv",
    ] {
        touch(root.path(), file);
    }
    let index = EpisodeIndex::scan(root.path()).unwrap();
    assert_eq!(index.episode_count(), 7);
    for (title, label) in [
        ("Fixture Show S01E01 1080p", "Fixture Show - S01E01"),
        ("Fixture Show S02E02", "Fixture Show - S02E02"),
        ("Loose Show S01E01", "Loose Show - S01E01"),
        ("Fixture Show S02E01-E02", "Fixture Show - S02E01-E02"),
        ("Fixture Show S02E01-02", "Fixture Show - S02E01-E02"),
        ("Fixture Show S01E04", "Fixture Show - S01E04"),
        ("Fixture Show S01E06", "Fixture Show - S01E06"),
        ("Fixture Show S01E01v2", "Fixture Show - S01E01"),
        ("Ver Show S01E01", "Ver Show - S01E01"),
    ] {
        assert_eq!(index.match_title(title).as_deref(), Some(label), "{title}");
    }
    for title in [
        "Fixture Show S01E05",
        "Fixture Show S01E09",
        "Absent Show S01E01",
        "The Fixture Show S01E01",
        "Fixture Show S01E01-E02",
        "Fixture Show S09E09",
        "Fixture Show S02E01E02E03",
        "Fixture Show S02E01-E02-E03",
        "Fixture Show S01E01-02",
        "Fixture Show S01E04E06",
        "Fixture Show S01E01.S01E09",
        "Fixture Show S01E01-02x265-GRP",
        "Fixture Show S01E0012",
        "Fixture Show S01E01B",
        "Part Show S01E01",
        "Hidden S01E01",
        "Someone Else S01E01",
    ] {
        assert_eq!(index.match_title(title), None, "{title}");
    }
}

#[cfg(unix)]
#[test]
fn tv_scan_owns_only_regular_videos_including_valid_symlinks() {
    use std::os::unix::{fs::symlink, net::UnixListener};

    let root = tempdir().unwrap();
    let media = root.path().join("TV");
    let show = media.join("Fixture Show");
    fs::create_dir_all(&show).unwrap();
    touch(root.path(), "real-video.mkv");
    symlink(
        root.path().join("real-video.mkv"),
        show.join("Fixture Show S01E01.mkv"),
    )
    .unwrap();
    symlink(
        root.path().join("missing-video.mkv"),
        show.join("Fixture Show S01E09.mkv"),
    )
    .unwrap();
    let _socket = UnixListener::bind(show.join("S01E05.mkv")).unwrap();
    let index = EpisodeIndex::scan(&media).unwrap();
    assert_eq!(index.episode_count(), 1);
    assert_eq!(
        index.match_title("Fixture Show S01E01").as_deref(),
        Some("Fixture Show - S01E01")
    );
    for n in [5, 9] {
        assert_eq!(index.match_title(&format!("Fixture Show S01E{n:02}")), None);
    }
}

#[cfg(unix)]
#[test]
fn a_symlink_loop_does_not_make_the_series_scan_incomplete() {
    use std::os::unix::fs::symlink;

    let root = tempdir().unwrap();
    own(root.path(), "Fixture Show", [(1, 1)]);
    let filename = "Fixture Show S01E09.mkv";
    symlink(filename, root.path().join("Fixture Show").join(filename)).unwrap();
    let library = tv(root.path());
    let index = library.episodes().unwrap();
    assert_eq!(index.episode_count(), 1);
    assert_eq!(index.match_title("Fixture Show S01E09"), None);
    let schedule = schedule("Fixture Show", [((1, 1), aired())], None, []);
    assert_eq!(
        &*show_status(&library, &schedule, 120),
        "Fixture Show · library complete: 1 of 1 aired"
    );
}

// The macOS test filesystem rejects these names with EILSEQ.
#[cfg(target_os = "linux")]
#[test]
fn non_utf8_media_paths_preserve_episode_identity_and_duplicate_series_state() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let root = tempdir().unwrap();
    let series = root.path().join("Fixture Show");
    fs::create_dir(&series).unwrap();
    let path = series.join(OsStr::from_bytes(b"unrelated \xff S01E01.mkv"));
    File::create(path).unwrap();
    let alias = root.path().join(OsStr::from_bytes(b"Fixture Show\xff"));
    fs::create_dir(&alias).unwrap();
    touch(&alias, "S01E09.mkv");
    let standalone = root.path().join(OsStr::from_bytes(b"Standalone \xff Show"));
    touch(&standalone, "S02E03.mkv");
    let other = root.path().join(OsStr::from_bytes(b"Other \xff Show"));
    touch(&other, "S02E04.mkv");
    let index = EpisodeIndex::scan(root.path()).unwrap();
    assert_eq!(index.episode_count(), 4);
    assert_eq!(index.series().len(), 3);
    let fixture = &index.series()[&["fixture".to_owned(), "show".to_owned()][..]];
    assert!(fixture.is_incomplete());
    assert_eq!(fixture.episodes(), &episode_set([(1, 1), (1, 9)]));
    for (title, label) in [
        ("Fixture Show S01E01", "Fixture Show - S01E01"),
        ("Fixture Show S01E09", "Fixture Show - S01E09"),
        ("Standalone Show S02E03", "Standalone � Show - S02E03"),
        ("Other Show S02E04", "Other � Show - S02E04"),
    ] {
        assert_eq!(index.match_title(title).as_deref(), Some(label));
    }
    assert_eq!(index.match_title("Standalone Show S02E04"), None);
    assert_eq!(index.match_title("Other Show S02E03"), None);
}

#[test]
#[cfg(target_os = "linux")]
fn first_folder_label_uses_surrogate_escape_sort_order() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let root = tempdir().unwrap();
    touch(
        &root.path().join(OsStr::from_bytes(b"Show \x80 X")),
        "S01E01.mkv",
    );
    touch(&root.path().join("Show – X"), "S01E02.mkv");
    let index = EpisodeIndex::scan(root.path()).unwrap();
    assert_eq!(
        index.match_title("Show X S01E01-E02").as_deref(),
        Some("Show – X - S01E01-E02")
    );
}

#[test]
fn duplicate_series_are_incomplete_but_preserve_warn_only_episode_matches() {
    let root = tempdir().unwrap();
    own(root.path(), "Fixture Show", [(1, 1)]);
    own(root.path(), "Fixture.Show", [(1, 2)]);
    let library = tv(root.path());
    let index = library.episodes().unwrap();
    let series = index.series().values().next().unwrap();
    assert_eq!(series.name(), "Fixture Show");
    assert!(series.is_incomplete());
    assert_eq!(series.episodes(), &episode_set([(1, 1), (1, 2)]));
    assert_eq!(
        index.match_title("Fixture Show S01E01-E02").as_deref(),
        Some("Fixture Show - S01E01-E02")
    );
    let show = schedule(
        "Fixture Show",
        [((1, 1), aired()), ((1, 2), aired())],
        None,
        [],
    );
    assert_eq!(
        &*show_status(&library, &show, 100),
        "Fixture Show · library scan incomplete"
    );
}

#[test]
fn scan_warns_only_for_unreadable_explicit_roots() {
    let root = tempdir().unwrap();
    touch(root.path(), "file-not-directory");
    let mut roots = LibraryRoots {
        movies_dir: Some(root.path().join("missing")),
        tv_dir: Some(root.path().join("file-not-directory")),
        ..Default::default()
    };
    let (library, warnings) = scan_libraries(&roots);
    assert!(!library.is_active());
    assert!(warnings.is_empty());
    roots.movies_dir_explicit = true;
    roots.tv_dir_explicit = true;
    let (library, warnings) = scan_libraries(&roots);
    assert!(!library.is_active());
    assert_eq!(
        warnings,
        [
            format!(
                "movie library check skipped: {} is not a readable directory",
                root.path().join("missing").display()
            ),
            format!(
                "TV library check skipped: {} is not a readable directory",
                root.path().join("file-not-directory").display()
            ),
        ]
    );
    roots.movies_dir = None;
    roots.tv_dir = None;
    let (library, warnings) = scan_libraries(&roots);
    assert!(!library.is_active());
    assert!(warnings.is_empty());
    let movies = root.path().join("Movies");
    fs::create_dir_all(movies.join("It (2017)")).unwrap();
    let shows = root.path().join("Shows");
    own(&shows, "It", [(1, 1)]);
    roots.movies_dir = Some(movies);
    roots.tv_dir = Some(shows);
    let (library, warnings) = scan_libraries(&roots);
    assert_eq!(
        library_counts(&library).as_deref(),
        Some("1 film + 1 episode")
    );
    assert!(warnings.is_empty());
}
