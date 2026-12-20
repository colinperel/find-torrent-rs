use super::*;
use crate::tui::{lines::details_text, presentation::plain};

fn listing(title: &str) -> ResultRow {
    let release = Release::from_payload(&serde_json::json!({
        "title": title, "indexer": "Fixture", "protocol": "torrent",
        "guid": "fixture", "indexerId": 1,
    }))
    .unwrap();
    ResultRow::new(1, release)
}

fn prepare(results: &[ResultRow], width: usize, settled: bool) -> PreparedTable {
    let rows: Vec<_> = results
        .iter()
        .map(|result| TableRow {
            release: &result.release,
            analysis: &result.analysis,
            position: result.position,
            picked: false,
            grabbed: false,
            suspect: false,
            in_library: false,
            group: GroupBadge::from(result),
        })
        .collect();
    TableView {
        rows: &rows,
        now: UtcDateTime::now(),
        show_protocol: false,
        show_library: true,
        library_pending: false,
        settled,
        skeleton: false,
        sort_order: (!results.iter().any(|row| row.season.is_some())).then_some(SortOrder::Quality),
    }
    .prepare(width)
}

#[test]
fn season_cues_fit_long_unicode_titles_with_hidden_picks() {
    let mut head = listing(&format!(
        "{} S03 1080p WEB-DL-A + Extras",
        "港 Coast ".repeat(12)
    ));
    let pack = head.analysis.facts.pack.as_ref().unwrap();
    head.season = crate::titles::SeriesYears::default().resolve(pack);
    head.group_size = 3;
    head.group_extras = true;
    head.folded_picks = 1;
    for width in [80, 100, 120, 160] {
        let table = prepare(std::slice::from_ref(&head), width, true);
        let text = plain(&table.rows[0]);
        for cue in ["▸3+E", "港", "S03", "[1 pack picked]"] {
            assert!(text.contains(cue), "{width}: {text}");
        }
    }
}

#[test]
fn display_offsets_follow_sanitization_but_evidence_uses_the_raw_name() {
    let raw = "Example\u{200b}Film.2024.480p.WEB-DL-GRP";
    let results = [listing(raw)];
    let analysis = &results[0].analysis;
    assert_eq!(analysis.facts.labels().get("resolution"), Some(&"SD"));
    assert_eq!(analysis.display.resolution.as_deref(), Some("480p"));
    assert_eq!(analysis.facts.identity, crate::titles::encode_identity(raw));
    let table = prepare(&results, 205, true);
    let text = plain(&table.rows[0]);
    assert!(text.contains("Example Film.2024-GRP"), "{text}");
    assert_eq!(results[0].release.title, raw);
}

#[test]
fn upstream_suffixes_survive_quality_extraction_without_inventing_missing_text() {
    for (episode, suffix) in [
        ("S02E02 The Kindness of Strangers", "D"),
        ("S01E10 Oh the Places Well Go", "DUSKL"),
        ("S03E10 Revelations Chapter Two", "DUS"),
    ] {
        let name = format!("FROM 2022 {episode}");
        let full = format!("{name} 2160p MGMP WEB-DL DDP5 1 H 265-DUSKLiGHT");
        let short = &full[..75];
        let results = [listing(&full), listing(short)];
        let table = prepare(&results, 205, true);
        for ((raw, group), (result, row)) in [(&*full, "DUSKLiGHT"), (short, suffix)]
            .into_iter()
            .zip(results.iter().zip(&table.rows))
        {
            assert_eq!(result.release.title, raw);
            let details = details_text(&result.release, None, None, 205, UtcDateTime::now());
            assert_eq!(plain(&details[0]), raw);
            let text = plain(row);
            let (title, _) = text.split_once("2160p WEB-DL HEVC DD+").unwrap();
            assert_eq!(
                title.trim().strip_prefix('1').unwrap().trim(),
                format!("{name} MGMP-{group}")
            );
        }
    }
}

#[test]
fn settled_columns_fit_all_results_not_just_the_viewport() {
    let results = [
        listing("Short 2022 1080p-GRP"),
        listing(
            "FROM 2022 S02E02 The Kindness of Strangers 2160p MGMP WEB-DL DDP5 1 H 265-DUSKLiGHT",
        ),
    ];
    let longest = "FROM 2022 S02E02 The Kindness of Strangers MGMP-DUSKLiGHT";
    for width in [130, 205] {
        let table = prepare(&results, width, true);
        let area = Rect::new(0, 0, width as u16, 2);
        let mut buf = Buffer::empty(area);
        for (offset, quality) in ["1080p", "2160p"].into_iter().enumerate() {
            table.draw(&mut buf, area, Some(offset), offset, true, false);
            let line = |y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            };
            let header = line(0);
            let row = line(1);
            let start = header.find("Quality").unwrap();
            assert_eq!(row.find(quality), Some(cell_len(&header[..start])));
            assert_eq!(
                start,
                header.find("Title").unwrap() + longest.len() + 1,
                "{row}"
            );
            if offset == 1 {
                assert!(row.contains(longest), "{row}");
            }
        }
    }
    let tight = plain(&prepare(&results, 120, true).rows[1]);
    for fragment in ["FROM", "2022", "S02E02", "…", "-DUSKLiGHT"] {
        assert!(tight.contains(fragment), "{tight}");
    }
    let streaming = |rows: &[ResultRow]| plain(&prepare(rows, 205, false).header);
    assert_eq!(streaming(&results[..1]), streaming(&results));
}

#[test]
fn outliers_do_not_separate_quality_from_titles_or_shift_grouped_names() {
    let long = format!("Outlier.{}.2026.1080p.WEB-DL-GRP", "Subtitle.".repeat(10));
    let mut results = [
        listing("First 2026 1080p"),
        listing("Second 2026 720p"),
        listing(&long),
    ];
    for (member, result) in results[..2].iter_mut().enumerate() {
        result.group = Some(Default::default());
        result.group_size = 12;
        result.alternate_number = member;
        result.expanded = true;
    }
    for width in [80, 120, 160, 206] {
        let table = prepare(&results, width, true);
        let header = plain(&table.header);
        let start = cell_len(header.split_once("Title").unwrap().0);
        for (row, name) in table.rows.iter().zip(["First", "Second", "Outlier"]) {
            let row = plain(row);
            assert_eq!(cell_len(row.split_once(name).unwrap().0), start, "{row}");
        }
        let outlier = plain(&table.rows[2]);
        assert!(
            outlier.contains('…') && outlier.contains("-GRP"),
            "{outlier}"
        );
        if width >= 160 {
            assert!(cell_len(header.split_once("Quality").unwrap().0) - start <= 65);
            assert_eq!(
                plain(&details_text(&results[2].release, None, None, width, UtcDateTime::now())[0]),
                long
            );
        }
    }
}

#[test]
fn standalone_dash_is_not_a_second_grab_marker() {
    let title = "- FROM 2022 S02E02 2160p WEB-DL-GRP";
    let results = [listing(title), listing("-42 2024 1080p-GRP")];
    let table = prepare(&results, 205, true);
    let start = cell_len(plain(&table.header).split_once("Title").unwrap().0);
    assert!(plain(&table.rows[0])[start..].starts_with("FROM 2022 S02E02-GRP "));
    assert!(plain(&table.rows[1])[start..].starts_with("-42 2024-GRP "));
    assert_eq!(results[0].release.title, title);
}
