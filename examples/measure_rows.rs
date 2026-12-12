//! Offline timings for the same row derivation used by the fullscreen UI.
use std::time::Instant;

use find_torrent::{
    client::IndexerAnswer,
    models::{IndexerRef, ProtocolFilter, Release, SortOrder},
    tui::{
        rows::RowModel,
        state::{SearchPhase, SearchRequest, Searching, StreamedSearch, TuiFilters},
    },
};
use serde_json::json;

fn main() {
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
        schedule: None,
        airdates_failed: false,
        skipped_indexers: 0,
        other_episodes: 0,
    };
    for (indexer, target) in (1u64..).zip(indexers) {
        let mut releases = Vec::new();
        for i in 0..400 {
            let quality = ["2160p BluRay HEVC", "1080p WEB-DL x264", "720p HDTV"][i % 3];
            let title = if i % 2 == 0 {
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
        searching.merged.as_mut().unwrap().add(IndexerAnswer {
            indexer: target,
            releases,
            error: None,
            skipped: 0,
        });
        let snapshot = searching.outcome().unwrap();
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
        measure(
            if searching.answered() == 1 {
                "cold"
            } else {
                "larger snapshot"
            },
            &filters,
        );
        filters.title_contains = "film".into();
        measure("refine", &filters);
        filters.title_contains.clear();
        filters.sort_explicit = true;
        filters.sort_order = SortOrder::Seeders;
        measure("sort", &filters);
        filters.sort_explicit = false;
        filters.sort_order = SortOrder::Quality;
        measure("restore", &filters);
    }
}
