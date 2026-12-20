//! Offline CPU timings for `just bench`, not end-to-end latency. Time worker
//! analysis, foreground snapshot and row derivation, and settled table
//! preparation separately. No scheduling, network, library lookups or
//! terminal I/O.
use super::{
    rows::RowModel,
    state::{AnalyzedAnswer, SearchPhase, SearchRequest, Searching, StreamedSearch, TuiFilters},
    table_view::{GroupBadge, TableRow, TableView},
};
use crate::{
    client::IndexerAnswer,
    models::{IndexerRef, ProtocolFilter, Release, SortOrder},
};
use serde_json::json;
use std::time::Instant;

/// Print row pipeline timings for synthetic releases to stdout.
///
/// The only entry point for the `measure_rows` example; not a stable API.
pub fn measure_rows() {
    for packs in [false, true] {
        measure_fixture(packs);
    }
}

fn measure_fixture(packs: bool) {
    println!("packs={packs}");
    let mut rows = RowModel::new(500, false);
    let mut filters = TuiFilters::new(ProtocolFilter::Torrent, SortOrder::Quality, 5.into(), None);
    let indexers: Vec<_> = (1..=4u64)
        .map(|id| IndexerRef {
            indexer_id: id.into(),
            name: format!("Fixture {id}"),
            enabled: true,
        })
        .collect();
    let now = Instant::now();
    let mut searching = Searching {
        request: SearchRequest::new("Example", false, None, None),
        generation: 1,
        phase: SearchPhase::Searching,
        since: now,
        phase_started: now,
        previous: None,
        merged: Some(StreamedSearch::new(indexers.clone())),
        matched_indexers: None,
        schedule: Default::default(),
        other_episodes: 0,
    };
    for (indexer, target) in (1u64..).zip(indexers) {
        let mut releases = Vec::new();
        filters.set_sort(None, false);
        for i in 0..400 {
            let quality = ["2160p BluRay HEVC", "1080p WEB-DL x264", "720p HDTV"][i % 3];
            let title = if packs {
                format!(
                    "Example Harbor {} S{:02} {quality} ENG-GRP{indexer}",
                    i / 20,
                    i % 20 + 1
                )
            } else if i % 2 == 0 {
                format!("Example Film {i} (2024) {quality} ENG-GRP{indexer}")
            } else {
                format!("Example Show {i} S02E03 {quality} DUAL-GRP{indexer}")
            };
            let release = Release::from_payload(&json!({
                "title": title, "protocol": "torrent", "indexerId": indexer,
                "indexer": format!("Fixture {indexer}"), "guid": format!("{indexer}-{i}"),
                "seeders": 10 + i, "size": 2_000_000_000 + i,
            }))
            .unwrap();
            releases.push(release);
        }
        let answer = IndexerAnswer {
            indexer: target,
            releases,
            error: None,
            skipped: 0,
        };
        let added = answer.releases.len();
        let start = Instant::now();
        let reply = AnalyzedAnswer::prepare(answer, None, Some(&searching.request.query), || false)
            .unwrap();
        let label = if indexer == 1 {
            "cold analysis"
        } else {
            "analysis"
        };
        println!(
            "{label:16} {added:4} new listings in {:.1?}",
            start.elapsed()
        );
        let start = Instant::now();
        searching.merged.as_mut().unwrap().add(reply);
        let snapshot = searching.outcome().unwrap();
        println!(
            "merge/snapshot   {:4} listings in {:.1?}",
            snapshot.len(),
            start.elapsed()
        );
        let mut measure = |label: &str, filters: &TuiFilters| {
            let start = Instant::now();
            rows.derive(Some(snapshot.clone()), filters);
            let elapsed = start.elapsed();
            assert!(!rows.is_empty());
            println!(
                "{label:16} {:4} listings -> {:3} visible in {elapsed:.1?}",
                snapshot.len(),
                rows.len()
            );
        };
        measure("derive", &filters);
        if packs {
            filters.choose_sort(super::state::TableSort::Season, false);
            measure("season", &filters);
        }
        filters.effective.title_contains = if packs { "harbor 1" } else { "film" }.into();
        measure("refine", &filters);
        filters.effective.title_contains.clear();
        filters.set_sort(Some(SortOrder::Seeders), snapshot.request.browse);
        measure("sort", &filters);
        filters.set_sort(None, snapshot.request.browse);
        measure("restore", &filters);
        if packs {
            filters.choose_sort(super::state::TableSort::Season, false);
            measure("season restore", &filters);
        }

        let table_rows: Vec<_> = rows
            .rows()
            .map(|row| TableRow {
                release: &row.release,
                analysis: &row.analysis,
                position: row.position,
                picked: row.selected,
                grabbed: false,
                suspect: row.suspect.is_some(),
                in_library: false,
                group: GroupBadge::from(row),
            })
            .collect();
        let table = TableView {
            rows: &table_rows,
            now: time::UtcDateTime::now(),
            show_protocol: false,
            show_library: false,
            library_pending: false,
            settled: true,
            skeleton: false,
            sort_order: (!filters.season_sort).then_some(filters.effective.sort_order),
        };
        for width in [80, 100, 120, 160] {
            let start = Instant::now();
            let _prepared = std::hint::black_box(table.prepare(width));
            println!(
                "prepare {width} cols {:4} visible in {:.1?}",
                rows.len(),
                start.elapsed()
            );
        }
    }
}
