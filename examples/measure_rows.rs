//! Offline timings for the same row derivation used by the fullscreen UI.
use std::time::Instant;

use find_torrent::{
    models::{ProtocolFilter, Release, SortOrder},
    tui::{
        rows::RowModel,
        state::{SearchOutcome, SearchRequest, TuiFilters},
    },
};
use serde_json::json;

fn main() {
    let mut rows = RowModel::new(500, false);
    let mut filters = TuiFilters::new(ProtocolFilter::Torrent, SortOrder::Quality, 5.into(), None);
    let mut releases = Vec::new();
    for indexer in 1..=4 {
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
        let snapshot = SearchOutcome::new(
            SearchRequest::new("Example", false, None, None),
            releases.clone(),
            None,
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
        measure(
            if indexer == 1 {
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
