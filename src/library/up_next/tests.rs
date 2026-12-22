use std::collections::{BTreeMap, BTreeSet};

use time::Date;

use super::{CaughtUp, Ineligible, Issue, Submissions, UpNextGroup, UpNextShow, UpNextStanding};
use crate::airdates::{Episode, ShowSchedule};
use crate::library::{Series, UpNextSearchPlan, release_coverage};

fn day(month: u8, date: u8) -> Date {
    Date::from_calendar_date(2026, month.try_into().unwrap(), date).expect("date")
}

fn today() -> Date {
    day(11, 1)
}

fn series(owned: &[(u32, u32)], incomplete: bool) -> Series {
    Series {
        name: "Alpha".into(),
        episodes: owned.iter().map(|&(s, e)| Episode::new(s, e)).collect(),
        specials: BTreeSet::new(),
        incomplete,
    }
}

fn schedule(status: Option<&str>, aired: &[(u32, u32, Date)]) -> ShowSchedule {
    ShowSchedule::new(
        "Alpha",
        aired
            .iter()
            .map(|&(s, e, d)| (Episode::new(s, e), d))
            .collect::<BTreeMap<_, _>>(),
        status.map(str::to_owned),
        BTreeSet::new(),
    )
}

fn tokens() -> Vec<String> {
    vec!["alpha".to_owned()]
}

fn eps(list: &[(u32, u32)]) -> Vec<Episode> {
    list.iter().map(|&(s, e)| Episode::new(s, e)).collect()
}

fn checked(owned: &[(u32, u32)], schedule: ShowSchedule) -> (Series, UpNextShow) {
    let series = series(owned, false);
    let mut show = UpNextShow::new(&series);
    show.record_schedule(Some(schedule), series.episodes(), today());
    (series, show)
}

#[test]
fn eligibility_and_unchecked_lookups_have_typed_standings() {
    let incomplete = UpNextShow::new(&series(&[(1, 1)], true));
    assert!(!incomplete.is_eligible());
    assert_eq!(
        incomplete.standing(),
        UpNextStanding::Issue(Issue::Ineligible(Ineligible::IncompleteScan))
    );
    let empty = UpNextShow::new(&series(&[], false));
    assert_eq!(
        empty.standing(),
        UpNextStanding::Issue(Issue::Ineligible(Ineligible::NoEpisodes))
    );

    let alpha = series(&[(1, 1)], false);
    let mut show = UpNextShow::new(&alpha);
    assert!(show.is_eligible());
    assert_eq!(show.standing(), UpNextStanding::NotChecked);
    show.record_schedule(None, alpha.episodes(), today());
    assert_eq!(show.standing(), UpNextStanding::Issue(Issue::Unmatched));
    assert!(show.schedule().is_none() && show.target().is_none());
}

#[test]
fn schedule_status_decides_ended_unknown_incomplete_and_caught_up() {
    let aired = [(1, 1, day(10, 1)), (1, 2, day(10, 8))];
    let standing = |status, owned: &[(u32, u32)], aired: &[(u32, u32, Date)]| {
        checked(owned, schedule(status, aired)).1.standing()
    };
    assert_eq!(
        standing(Some("Ended"), &[(1, 1)], &aired),
        UpNextStanding::Ended
    );
    // Any reported non-running status counts as ended, even an empty one.
    assert_eq!(standing(Some(""), &[(1, 1)], &aired), UpNextStanding::Ended);
    assert_eq!(
        standing(None, &[(1, 1)], &aired),
        UpNextStanding::Issue(Issue::StatusUnknown)
    );
    assert_eq!(
        standing(Some("Running"), &[(1, 1)], &[]),
        UpNextStanding::Issue(Issue::DatesIncomplete)
    );
    assert_eq!(
        standing(Some("Running"), &[(1, 2)], &aired),
        UpNextStanding::CaughtUp(CaughtUp::OlderGaps)
    );
    assert_eq!(
        standing(
            Some("Running"),
            &[(1, 1), (1, 2)],
            &[(1, 1, day(10, 1)), (1, 2, day(10, 8)), (1, 3, day(12, 1))]
        ),
        UpNextStanding::CaughtUp(CaughtUp::NextAnnounced)
    );
    assert_eq!(
        standing(Some("Running"), &[(1, 1), (1, 2)], &aired),
        UpNextStanding::CaughtUp(CaughtUp::NoDateAnnounced)
    );
}

#[test]
fn groups_order_ready_then_submitted_then_caught_up_ended_unchecked_issues() {
    use UpNextGroup::*;
    let mut groups = vec![Issue, NotChecked, Ended, CaughtUp, Submitted, Ready];
    groups.sort();
    assert_eq!(
        groups,
        [Ready, Submitted, CaughtUp, Ended, NotChecked, Issue]
    );
    assert_eq!(
        UpNextStanding::Issue(super::Issue::DatesIncomplete).group(),
        Issue
    );
    assert_eq!(
        UpNextStanding::CaughtUp(super::CaughtUp::OlderGaps).group(),
        CaughtUp
    );
}

#[test]
fn unresolved_packs_resolve_once_at_the_submission_cutoff() {
    let alpha = series(&[(1, 1)], false);
    let mut show = UpNextShow::new(&alpha);
    let mut session = Submissions::default();
    session.record([(release_coverage("Alpha S01 Complete").unwrap(), day(10, 8))]);
    show.record_failure();
    assert!(!show.apply_submissions(&tokens(), &mut session));
    show.record_schedule(None, alpha.episodes(), today());
    assert!(!show.apply_submissions(&tokens(), &mut session));

    let mut aired = vec![(1, 2, day(10, 8)), (1, 3, day(10, 9)), (2, 1, day(10, 8))];
    show.record_schedule(
        Some(schedule(Some("Running"), &aired)),
        alpha.episodes(),
        today(),
    );
    assert!(show.apply_submissions(&tokens(), &mut session));
    assert_eq!(show.submitted(), eps(&[(1, 2)]));
    assert_eq!(show.outstanding(), eps(&[(1, 3), (2, 1)]));

    // A retroactive addition is not part of an already resolved pack.
    aired.push((1, 4, day(10, 7)));
    show.record_schedule(
        Some(schedule(Some("Running"), &aired)),
        alpha.episodes(),
        today(),
    );
    assert!(!show.apply_submissions(&tokens(), &mut session));
    assert_eq!(show.outstanding(), eps(&[(1, 3), (1, 4), (2, 1)]));
}

#[test]
fn late_pack_excludes_upcoming_gaps_owned_episodes_ended_shows_and_later_airings() {
    let aired = [
        (1, 2, day(11, 2)),
        (1, 3, day(11, 2)),
        (1, 4, day(11, 2)),
        (1, 5, day(11, 3)),
    ];
    for status in ["Running", "Ended"] {
        let (_, mut show) = checked(&[(1, 1), (1, 3)], schedule(Some(status), &aired));
        let mut session = Submissions::default();
        session.record([(release_coverage("Alpha S01 Complete").unwrap(), day(11, 2))]);
        assert!(!show.apply_submissions(&tokens(), &mut session));

        // A different scan makes every candidate visible. Only E04 of a
        // running show was beyond the original frontier and aired at claim.
        let rescanned = series(&[(1, 1)], false);
        let mut later = UpNextShow::new(&rescanned);
        later.record_schedule(
            Some(schedule(Some("Running"), &aired)),
            rescanned.episodes(),
            day(11, 3),
        );
        later.apply_submissions(&tokens(), &mut session);
        let expected = if status == "Running" {
            eps(&[(1, 4)])
        } else {
            vec![]
        };
        assert_eq!(later.submitted(), expected, "{status}");
    }
}

#[test]
fn partial_coverage_keeps_outstanding_ready_until_all_are_submitted() {
    let aired = [
        (1, 1, day(10, 1)),
        (1, 2, day(10, 8)),
        (1, 3, day(10, 15)),
        (1, 4, day(10, 22)),
        (2, 1, day(10, 29)),
    ];
    let (alpha, mut show) = checked(&[(1, 1)], schedule(Some("Running"), &aired));
    assert_eq!(show.standing(), UpNextStanding::Ready);
    assert_eq!(show.target(), Some(&Episode::new(1, 2)));
    assert_eq!(
        show.search_plan(),
        Some(UpNextSearchPlan::Season {
            season: 1u64.into(),
            episodes: eps(&[(1, 2), (1, 3), (1, 4)]),
        })
    );

    // Other shows' releases and episodes outside the ready set submit nothing.
    let ignored = [
        "Bravo S01E02 1080p ENG",
        "Alpha S01E99 1080p ENG",
        "Alpha S03 Complete 1080p WEB-DL",
    ]
    .map(|title| release_coverage(title).expect("coverage"));
    let mut session = Submissions::default();
    session.record(ignored.map(|coverage| (coverage, today())));
    assert!(!show.apply_submissions(&tokens(), &mut session));
    assert!(show.submitted().is_empty());

    let multi = release_coverage("Alpha S01E02-E03 1080p").expect("coverage");
    session.record([(multi.clone(), today())]);
    assert!(show.apply_submissions(&tokens(), &mut session));
    session.record([(multi, today())]);
    assert!(
        !show.apply_submissions(&tokens(), &mut session),
        "already submitted"
    );
    assert_eq!(show.submitted(), eps(&[(1, 2), (1, 3)]));
    assert_eq!(show.outstanding(), eps(&[(1, 4), (2, 1)]));
    assert_eq!(show.standing(), UpNextStanding::Ready);
    assert_eq!(
        show.search_plan(),
        Some(UpNextSearchPlan::Episode(Episode::new(1, 4)))
    );

    // An unchanged refresh keeps the session's submissions.
    show.record_schedule(
        Some(schedule(Some("Running"), &aired)),
        alpha.episodes(),
        today(),
    );
    assert_eq!(show.submitted(), eps(&[(1, 2), (1, 3)]));

    let packs = [
        "Alpha S01 Complete 1080p WEB-DL",
        "Alpha S02 Complete 1080p WEB-DL",
    ]
    .map(|title| release_coverage(title).expect("coverage"));
    session.record(packs.map(|coverage| (coverage, today())));
    assert!(show.apply_submissions(&tokens(), &mut session));
    assert_eq!(show.standing(), UpNextStanding::Submitted);
    assert!(show.target().is_none() && show.search_plan().is_none());

    // Episodes that are owned after a rescan are no longer submissions.
    let owned = series(&[(1, 1), (1, 2), (1, 3), (1, 4)], false);
    show.record_schedule(
        Some(schedule(Some("Running"), &aired)),
        owned.episodes(),
        today(),
    );
    assert_eq!(show.submitted(), eps(&[(2, 1)]));
    assert_eq!(show.standing(), UpNextStanding::Submitted);

    // A failed lookup drops the projection but not the session's submissions.
    show.record_failure();
    assert_eq!(show.standing(), UpNextStanding::Issue(Issue::LookupFailed));
    assert!(show.submitted().is_empty() && show.progress().is_none());
    show.record_schedule(
        Some(schedule(Some("Running"), &aired)),
        alpha.episodes(),
        today(),
    );
    assert_eq!(show.standing(), UpNextStanding::Ready);
    assert!(show.apply_submissions(&tokens(), &mut session));
    assert_eq!(show.standing(), UpNextStanding::Submitted);
}
