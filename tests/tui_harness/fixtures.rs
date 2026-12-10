//! Synthetic Prowlarr, TVmaze, and media-library fixtures mirroring the oracle's
//! `find_torrent_tui_harness.py`. Never touches the real filesystem outside caller TempDirs.
#![allow(dead_code)]

use chrono::{Duration, NaiveDate, Utc};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub const API_KEY: &str = "testkey123";
pub const PROXIED_URL: &str = "http://127.0.0.1:9696/1/download?apikey=testkey123&link=abc";
pub const DIRECT_URL: &str = "https://tracker.example/dl/3?passkey=SECRETPASS";

const GIB: u64 = 1024 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;

pub fn indexers_default() -> Value {
    json!([
        {"id": 1, "name": "The Pirate Bay", "enable": true},
        {"id": 2, "name": "YTS", "enable": true},
    ])
}

pub fn releases_default() -> Vec<Value> {
    vec![
        json!({
            "title": "Flagged.Film.2012.1080p.GOOD",
            "seeders": 300,
            "size": 3_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": "AAAA",
            "guid": "magnet:?xt=urn:btih:AAAA",
        }),
        json!({
            "title": "Movie.2012.720p.SECOND",
            "seeders": 100,
            "size": 1_000_000_000_u64,
            "indexer": "YTS",
            "indexerId": 2,
            "infoHash": "BBBB",
            "guid": "magnet:?xt=urn:btih:BBBB",
            "publishDate": "2024-01-02T00:00:00Z",
        }),
        // Protocol-less and no infoHash: only --protocol any admits it.
        json!({
            "title": "Movie.2012.NOPROTO",
            "seeders": 42,
            "size": 800_000_000_u64,
            "indexer": "YTS",
            "indexerId": 2,
            "guid": "https://example.invalid/x/2",
        }),
        // No guid: visible, never grabbable.
        json!({
            "title": "Movie.2012.NOGUID",
            "seeders": 30,
            "size": 500_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": "GGGG",
        }),
        json!({
            "title": "Movie.2012.LOWSEED",
            "seeders": 1,
            "size": 2_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": "CCCC",
            "guid": "magnet:?xt=urn:btih:CCCC",
        }),
    ]
}

pub fn hostile_release() -> Value {
    json!({
        "title": "Movie.2012.HOSTILE",
        "seeders": 20,
        "size": 600_000_000_u64,
        "indexer": "Bad\x1b]52;c;aGVsbG8=\x07Indexer",
        "indexerId": 1,
        "infoHash": "EEEE\x1b]52;c;aGVsbG8=\x07",
        "guid": "magnet:?xt=urn:btih:EEEE",
        "categories": [{"id": 2000, "name": "Mov\x1b]52;c;aGVsbG8=\x07ies"}],
    })
}

pub fn link_releases() -> Vec<Value> {
    let other_proxied = PROXIED_URL
        .replace("apikey", "APIKEY")
        .replace("testkey123", "otherkey");
    vec![
        json!({
            "title": "Links.Film.2012.1080p.MAGNET",
            "seeders": 300,
            "size": 1_000_000_000_u64,
            "indexer": "YTS",
            "indexerId": 2,
            "infoHash": "LNK1",
            "guid": "magnet:?xt=urn:btih:LNK1",
            "magnetUrl": PROXIED_URL,
            "downloadUrl": PROXIED_URL,
            "infoUrl": "https://tracker.example/details/1",
        }),
        json!({
            "title": "Links.Film.2012.1080p.PROXIED",
            "seeders": 200,
            "size": 1_000_000_000_u64,
            "indexer": "YTS",
            "indexerId": 2,
            "infoHash": "LNK2",
            "protocol": "torrent",
            "guid": "https://tracker.example/details/2",
            "magnetUrl": other_proxied,
            "downloadUrl": PROXIED_URL,
            "infoUrl": "javascript:alert(1)",
        }),
        json!({
            "title": "Links.Film.2012.1080p.DIRECT",
            "seeders": 100,
            "size": 1_000_000_000_u64,
            "indexer": "YTS",
            "indexerId": 2,
            "infoHash": "LNK3",
            "protocol": "torrent",
            "guid": "https://tracker.example/details/3",
            "downloadUrl": DIRECT_URL,
            "infoUrl": "https://tracker.example/details/3\x1b]52;c;aGVsbG8=\x07",
        }),
    ]
}

pub fn long_title_release() -> Value {
    json!({
        "title": "Fritchey G SQL Server 2025 Query Performance Tuning Troubleshoot and Optimize Query Performance Seventh Edition 2025 PDF EPUB Retail eBook",
        "seeders": 56,
        "size": 45_000_000_u64,
        "indexer": "Torrent Downloads",
        "indexerId": 1,
        "infoHash": "LLLL",
    })
}

pub fn big_releases() -> Vec<Value> {
    (0..320_u64)
        .map(|index| {
            json!({
                "title": format!("Browse.Film.{index:03}.1080p.WEB-DL.x265.AAC"),
                "seeders": 2_000 + index * 13,
                "size": 2_000_000_000_u64,
                "indexer": "The Pirate Bay",
                "indexerId": 1,
                "infoHash": format!("BIG{index:04}"),
                "guid": format!("magnet:?xt=urn:btih:BIG{index:04}"),
            })
        })
        .collect()
}

pub fn rich_release() -> Value {
    json!({
        "title": "Rich.Film.2024.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-GRP",
        "seeders": 900,
        "leechers": 1_234,
        "files": 3,
        "size": 20_000_000_000_u64,
        "indexer": "YTS",
        "indexerId": 2,
        "infoHash": "RRRR",
        "guid": "magnet:?xt=urn:btih:RRRR",
        "publishDate": "2024-01-02T00:00:00Z",
        "categories": [{"id": 2000, "name": "Movies"}, {"id": 100467, "name": null}],
        "protocol": "torrent",
    })
}

pub fn age_releases() -> Vec<Value> {
    let now = Utc::now();
    let dates = [
        (now - Duration::days(0))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        (now - Duration::days(59))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        (now - Duration::days(335))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        (now - Duration::days(710))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
        "2000-01-02T00:00:00Z".to_string(),
    ];
    dates
        .into_iter()
        .enumerate()
        .map(|(number, published)| {
            json!({
                "title": format!("Aged.Film.2024.1080p.WEB-DL.x264-AGE{number}"),
                "seeders": 100 - number as u64,
                "size": 2_000_000_000_u64,
                "indexer": "The Pirate Bay",
                "indexerId": 1,
                "infoHash": format!("AGE{number}"),
                "guid": format!("magnet:?xt=urn:btih:AGE{number}"),
                "publishDate": published,
                "protocol": "torrent",
            })
        })
        .collect()
}

pub fn shared_releases() -> Vec<Value> {
    (1..=3_u64)
        .map(|index| {
            json!({
                "title": format!("Fixture Show 2024 S01E0{index} 1080p WEB-DL x264-GRP{index}"),
                "seeders": 100 - index,
                "size": 1_000_000_000_u64,
                "indexer": "The Pirate Bay",
                "indexerId": 1,
                "infoHash": format!("SHAR{index}"),
                "guid": format!("magnet:?xt=urn:btih:SHAR{index}"),
            })
        })
        .collect()
}

pub fn unshared_releases() -> Vec<Value> {
    vec![
        json!({
            "title": "Fixture Show 2024 S01E01 1080p WEB-DL x264-GRP",
            "seeders": 100,
            "size": 1_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": "UNSH1",
            "guid": "magnet:?xt=urn:btih:UNSH1",
        }),
        json!({
            "title": "Another Thing 1999 720p BluRay x264-OTHER",
            "seeders": 90,
            "size": 500_000_000_u64,
            "indexer": "YTS",
            "indexerId": 2,
            "infoHash": "UNSH2",
            "guid": "magnet:?xt=urn:btih:UNSH2",
        }),
    ]
}

pub fn prefix_only_releases() -> Vec<Value> {
    ["1080p WEB-DL-GRP", ""]
        .into_iter()
        .enumerate()
        .map(|(i, tail)| {
            let index = i + 1;
            json!({
                "title": format!("Fixture Show 2024 {tail}"),
                "seeders": 50,
                "size": 100_000_000_u64,
                "indexer": "YTS",
                "indexerId": 2,
                "infoHash": format!("PONL{index}"),
                "guid": format!("magnet:?xt=urn:btih:PONL{index}"),
            })
        })
        .collect()
}

pub fn season_releases() -> Vec<Value> {
    let mut out: Vec<Value> = [11_u64, 12, 13]
        .into_iter()
        .map(|season| {
            json!({
                "title": format!("Fixture Show S{season:02}E01 1080p WEB-DL x264-GRP"),
                "seeders": 200 - season,
                "size": 1_000_000_000_u64,
                "indexer": "The Pirate Bay",
                "indexerId": 1,
                "infoHash": format!("SEAS{season}"),
                "guid": format!("magnet:?xt=urn:btih:SEAS{season}"),
            })
        })
        .collect();
    out.push(json!({
        "title": "Fixture Show Complete 1080p WEB-DL x264-GRP",
        "seeders": 90,
        "size": 9_000_000_000_u64,
        "indexer": "YTS",
        "indexerId": 2,
        "infoHash": "SEASNONE",
        "guid": "magnet:?xt=urn:btih:SEASNONE",
    }));
    out
}

pub fn only13_releases() -> Vec<Value> {
    [1_u64, 2]
        .into_iter()
        .map(|episode| {
            json!({
                "title": format!("Fixture Show S13E{episode:02} 1080p WEB-DL x264-GRP"),
                "seeders": 100 - episode,
                "size": 1_000_000_000_u64,
                "indexer": "YTS",
                "indexerId": 2,
                "infoHash": format!("ONLY{episode}"),
                "guid": format!("magnet:?xt=urn:btih:ONLY{episode}"),
            })
        })
        .collect()
}

pub fn more_episodes_releases() -> Vec<Value> {
    [
        "Show S01E01-S01E10 1080p",
        "Show S01E01 to S01E10",
        "Show.S01E01.S01E02",
        "Show S01E05+E06",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, title)| {
        json!({
            "title": title,
            "seeders": 300,
            "size": 3_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": format!("ME{i}"),
            "guid": format!("magnet:?xt=urn:btih:ME{i}"),
        })
    })
    .collect()
}

pub fn resolution_fixture_releases() -> Vec<Value> {
    [
        "Fixture 2160p",
        "Fixture 1080p",
        "Fixture 720p",
        "Fixture untagged",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, title)| {
        json!({
            "title": title,
            "seeders": 300,
            "size": 3_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": format!("R{i}"),
            "guid": format!("magnet:?xt=urn:btih:R{i}"),
        })
    })
    .collect()
}

pub fn kind_fixture_releases() -> Vec<Value> {
    [
        "Fixture S01-S03 COMPLETE 1080p",
        "Fixture S01E05 1080p",
        "Fixture S01E01-E02 1080p",
        "Fixture Special 1080p",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, title)| {
        json!({
            "title": title,
            "seeders": 300,
            "size": 3_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": format!("K{i}"),
            "guid": format!("magnet:?xt=urn:btih:K{i}"),
        })
    })
    .collect()
}

pub fn language_owned_releases() -> Vec<Value> {
    ["Fixture 2024 1080p HINDI-GRP", "Fixture 2024 1080p ENG-GRP"]
        .into_iter()
        .map(|title| {
            json!({
                "title": title,
                "seeders": 300,
                "size": 3_000_000_000_u64,
                "indexer": "The Pirate Bay",
                "indexerId": 1,
                "infoHash": title,
                "guid": title,
            })
        })
        .collect()
}

pub fn language_fixture_releases() -> Vec<Value> {
    [
        "Fixture 2024 2160p HINDI-GRP",
        "Fixture 2024 1080p ITA ENG-GRP",
        "Fixture 2024 720p MULTi-GRP",
        "Fixture 2024 720p-GRP",
    ]
    .into_iter()
    .map(|title| {
        json!({
            "title": title,
            "seeders": 300,
            "size": 3_000_000_000_u64,
            "indexer": "The Pirate Bay",
            "indexerId": 1,
            "infoHash": title,
            "guid": title,
        })
    })
    .collect()
}

#[allow(clippy::too_many_arguments)]
fn design_release(
    number: usize,
    title: &str,
    seeders: u64,
    leechers: u64,
    size: u64,
    indexer: &str,
    days: i64,
    files: u64,
    category: &str,
    protocol: &str,
) -> Value {
    let published = (Utc::now() - Duration::days(days))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let indexer_id = if indexer == "The Pirate Bay" { 1 } else { 2 };
    json!({
        "title": title,
        "seeders": seeders,
        "leechers": leechers,
        "size": size,
        "indexer": indexer,
        "indexerId": indexer_id,
        "infoHash": format!("H{number:04}"),
        "guid": format!("magnet:?xt=urn:btih:H{number:04}"),
        "files": files,
        "publishDate": published,
        "categories": [{"id": 2000, "name": category}],
        "protocol": protocol,
    })
}

pub fn dune_releases() -> Vec<Value> {
    let gib = |n: f64| (n * GIB as f64) as u64;
    let mib = |n: f64| (n * MIB as f64) as u64;
    vec![
        design_release(
            1,
            "Dune.Part.Two.2024.2160p.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX",
            1840,
            212,
            gib(23.4),
            "TorrentGalaxy",
            210,
            2,
            "Movies",
            "torrent",
        ),
        design_release(
            2,
            "Dune.Part.Two.2024.1080p.WEBRip.x265.10bit.AAC5.1-[YTS.MX]",
            1502,
            98,
            gib(2.4),
            "YTS",
            205,
            3,
            "Movies",
            "torrent",
        ),
        design_release(
            3,
            "Dune Part Two (2024) 1080p BluRay x264 DTS-HD MA 7.1-FGT",
            960,
            140,
            gib(14.8),
            "1337x",
            150,
            4,
            "Movies",
            "torrent",
        ),
        design_release(
            4,
            "Dune.Part.Two.2024.2160p.UHD.BluRay.REMUX.DV.HDR.HEVC.TrueHD.7.1.Atmos-FraMeSToR",
            611,
            302,
            gib(71.9),
            "TorrentGalaxy",
            140,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            5,
            "Dune.2021.2160p.HMAX.WEB-DL.DDP5.1.Atmos.HDR.HEVC-CMRG",
            540,
            31,
            gib(19.1),
            "The Pirate Bay",
            990,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            6,
            "Dune.Part.Two.2024.720p.WEBRip.x264.AAC-[YTS.MX]",
            498,
            20,
            gib(1.3),
            "YTS",
            205,
            3,
            "Movies",
            "torrent",
        ),
        design_release(
            7,
            "Dune Part Two 2024 1080p WEB-DL HEVC x265 5.1 BONE",
            377,
            44,
            gib(1.9),
            "The Pirate Bay",
            208,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            8,
            "Dune.2021.1080p.BluRay.x264.DTS-HD.MA.7.1-SWTYBLZ",
            260,
            12,
            gib(16.2),
            "1337x",
            940,
            2,
            "Movies",
            "torrent",
        ),
        design_release(
            9,
            "Dune Part Two 2024 HDCAM c1nem4 x264-SUNSCREEN",
            190,
            8,
            gib(1.1),
            "The Pirate Bay",
            290,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            10,
            "Dune.Part.Two.2024.MULTi.1080p.WEB.H264-FW",
            88,
            6,
            gib(6.3),
            "TorrentGalaxy",
            200,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            11,
            "Dune.Part.Two.2024.1080p.AMZN.WEB-DL.DDP5.1.H.264-FLUX",
            64,
            11,
            gib(9.8),
            "1337x",
            207,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            12,
            "Dune Part Two 2024 Hindi Dubbed 480p",
            3,
            1,
            mib(450.0),
            "The Pirate Bay",
            180,
            1,
            "Movies",
            "torrent",
        ),
        design_release(
            13,
            "Dune.Part.Two.2024.1080p.Usenet",
            0,
            0,
            gib(8.0),
            "NZBgeek",
            200,
            1,
            "Movies",
            "usenet",
        ),
    ]
}

pub fn severance_releases() -> Vec<Value> {
    let gib = |n: f64| (n * GIB as f64) as u64;
    let mut out: Vec<Value> = (1..=8_usize)
        .map(|ep| {
            design_release(
                13 + ep,
                &format!("Severance.S02E{ep:02}.1080p.ATVP.WEB-DL.DDP5.1.Atmos.H.264-FLUX"),
                900 - ep as u64 * 40,
                30,
                gib(4.1),
                "TorrentGalaxy",
                300 - ep as i64 * 7,
                1,
                "TV",
                "torrent",
            )
        })
        .collect();
    out.push(design_release(
        22,
        "Severance.S02.COMPLETE.2160p.ATVP.WEB-DL.DDP5.1.Atmos.DV.HDR.H.265-FLUX",
        1210,
        180,
        gib(61.0),
        "1337x",
        230,
        10,
        "TV",
        "torrent",
    ));
    out.push(design_release(
        23,
        "Severance.S01E04.1080p.ATVP.WEB-DL.DDP5.1.H.264-NTb",
        2100,
        15,
        gib(3.2),
        "The Pirate Bay",
        1300,
        1,
        "TV",
        "torrent",
    ));
    out.push(design_release(
        24,
        "Severance.S01.1080p.ATVP.WEBRip.x265-RARBG",
        1700,
        22,
        gib(7.7),
        "1337x",
        1250,
        9,
        "TV",
        "torrent",
    ));
    out
}

pub fn visionquest_releases() -> Vec<Value> {
    [
        (
            "VisionQuest S01E05 Firewall 1080p WEB iso",
            4000_u64,
            "Torrent Downloads",
        ),
        (
            "VisionQuest S01E05 Firewall 720p 7z",
            3000,
            "Torrent Downloads",
        ),
        ("VisionQuest S01E05 Firewall CAKES", 900, "LimeTorrents"),
        ("VisionQuest S01E04 Rewind 1080p WEB h264-GRP", 800, "YTS"),
        ("VisionQuest S01E06 1080p WEB h264-GRP", 700, "YTS"),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (title, seeders, indexer))| {
        json!({
            "title": title,
            "seeders": seeders,
            "size": 2_000_000_000_u64,
            "indexer": indexer,
            "indexerId": 1,
            "infoHash": format!("VQ{index}"),
            "guid": format!("magnet:?xt=urn:btih:VQ{index}"),
            "protocol": "torrent",
        })
    })
    .collect()
}

/// VisionQuest schedule relative to `today`:
/// - E04 aired 3 days ago
/// - E05 airs 4 days from `today` (unaired suspect: >1 day after today)
/// - E06 has no airdate (null)
pub fn visionquest_show(today: NaiveDate) -> Value {
    let e04 = (today - Duration::days(3)).format("%Y-%m-%d").to_string();
    let e05 = (today + Duration::days(4)).format("%Y-%m-%d").to_string();
    json!({
        "name": "VisionQuest",
        "_embedded": {
            "episodes": [
                {"season": 1, "number": 4, "airdate": e04},
                {"season": 1, "number": 5, "airdate": e05},
                {"season": 1, "number": 6, "airdate": null},
            ]
        }
    })
}

pub fn make_library(root: &Path) {
    fs::create_dir_all(root.join("Movies").join("Flagged Film (2012)")).unwrap();
    fs::create_dir_all(root.join("TV Shows")).unwrap();
}

pub fn make_design_library(root: &Path) {
    fs::create_dir_all(root.join("Movies").join("Dune (2021)")).unwrap();
    let season = root.join("TV Shows").join("Severance").join("Season 01");
    fs::create_dir_all(&season).unwrap();
    fs::write(season.join("Severance - S01E04 - In Perpetuity.mkv"), []).unwrap();
}
