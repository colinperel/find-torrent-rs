use super::*;

#[test]
fn cached_and_uncached_decisions_agree_as_the_view_changes() {
    let rows: Vec<_> = [
        "Other.2024.2160p.BluRay",
        "From.2022.720p.WEB-DL",
        "From.2022.1080p.FRENCH",
        "From.S01E01.1080p.BluRay",
        "From.S02.Complete.720p",
        "From.S01E02.1080p.iso",
        "From.S01E01.720p",
        "From.2022.480p.YTS",
        "From.2022.720p.WEB-DL",
        "From.\u{200b}2022.CAM",
        "From",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, title)| {
        let mut row = Release::from_payload(&serde_json::json!({
            "title": title, "protocol":"torrent", "seeders": 10 + i,
            "size": 4_000_000_000u64, "indexerId":1, "guid": i.to_string(),
        }))
        .unwrap();
        if matches!(i, 1 | 8) {
            row.info_hash = Some("a".repeat(40));
        }
        row
    })
    .collect();
    let cached: Vec<_> = rows
        .iter()
        .map(|r| ListingFacts::analyze(&r.title))
        .collect();
    let facts: Vec<_> = cached.iter().collect();
    let releases: Vec<_> = rows.iter().collect();
    let preferred = titles::TitleYear::query("From (2022)").unwrap();
    let flag = |r: &Release| titles::archive_token(&r.title).map(Suspicion::Archive);
    let owned = |r: &Release| r.guid.as_deref() == Some("8");
    let marked = |r: &Release| r.guid.as_deref() == Some("1");
    let compare = |filters: &Filters, hint, hide_owned: bool| {
        let run = |cache| {
            filter_with_facts(
                &releases,
                filters,
                Overlays {
                    suspect: Some(&flag),
                    in_library: hide_owned.then_some(&owned),
                    prefer_listing: Some(&marked),
                },
                cache,
                hint,
            )
        };
        let cold = run(None);
        assert_eq!(run(Some(&facts)), cold, "{filters:?}");
        cold
    };

    let mut filters = Filters::default();
    let quality = compare(&filters, None, false);
    assert_eq!(quality.kept[0], 0);
    assert_eq!(quality.count(ExclusionReason::Duplicate), 1);
    assert_eq!(quality.suspect_total, 1);
    assert_eq!(quality.foreign_total, 1);
    let promoted = compare(&filters, Some(&preferred), true);
    assert_eq!(promoted.kept[0], 2);
    assert!(promoted.kept.contains(&1) && !promoted.kept.contains(&8));

    filters.ranking.resolution_order = vec!["720p"];
    filters.prefer_english = true;
    let reranked = compare(&filters, Some(&preferred), false);
    assert_eq!(reranked.kept[0], 1);
    filters.hide_suspect = false;
    filters.english_only = true;
    filters.season = Some(1);
    filters.kind = KindFilter::Episodes;
    filters.resolution.insert("1080p".into());
    filters.title_contains = "FROM".into();
    let episodes = compare(&filters, None, true);
    assert!(episodes.kept.contains(&3) && episodes.kept.contains(&5));
    assert_eq!(episodes.count(ExclusionReason::Season), 1);
    assert_eq!(episodes.count(ExclusionReason::English), 1);
    filters.kind = KindFilter::Packs;
    filters.sort_order = SortOrder::Prowlarr;
    let packs = compare(&filters, None, false);
    assert!(!packs.kept.contains(&3));
    assert!(packs.count(ExclusionReason::Kind) > 0);
}
