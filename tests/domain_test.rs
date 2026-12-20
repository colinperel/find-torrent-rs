#[path = "domain/identity.rs"]
mod identity;
#[path = "domain/ranking.rs"]
mod ranking;

use serde_json::{Value, json};
use trova::client::{parse_indexer_payload, parse_search_payload};
use trova::results::Suspicion;
use trova::titles::archive_token;
use trova::{datetime::parse_date, formatting::*, json_listing::JsonRow, models::*};

fn projection(row: JsonRow<'_>) -> Value {
    serde_json::to_value(row).unwrap()
}

fn release(v: Value) -> Release {
    Release::from_payload(&v).unwrap()
}

#[test]
fn option_values_and_search_defaults() {
    for bad in ["0", "-3", "", "two"] {
        assert!(positive_int(bad).is_err())
    }
    assert!(nonnegative_int("-1").is_err());
    // Python int(): Unicode digits, single underscores, int's own whitespace.
    for (text, n) in [
        ("１２", 12),
        ("1_000", 1000),
        ("\u{3000}5\u{85}", 5),
        ("٣", 3),
    ] {
        assert_eq!(
            (positive_int(text), nonnegative_int(text)),
            (Ok(n.into()), Ok(n.into()))
        );
    }
    for bad in ["_1", "1_", "1__0", "\x1c5", "- 5", "1\u{200b}"] {
        assert_eq!(
            nonnegative_int(bad),
            Err("must be an integer".into()),
            "{bad:?}"
        );
    }
    // CPython's default 4300-digit limit counts leading zeros, not signs or underscores.
    let zeros = "0".repeat(4300);
    for text in [
        zeros.clone(),
        format!("-{zeros}"),
        zeros.replace("00", "0_0"),
    ] {
        assert_eq!(nonnegative_int(&text), Ok(0.into()));
    }
    for text in [format!("{zeros}0"), format!("+{zeros}0")] {
        assert_eq!(nonnegative_int(&text), Err("must be an integer".into()));
    }
    assert!(
        category_ids(&format!("{zeros}0"))
            .unwrap_err()
            .contains("is neither an integer")
    );
    let huge = "-99999999999999999999999";
    assert_eq!(nonnegative_int(huge), Err("cannot be negative".into()));
    assert_eq!(positive_int(huge), Err("must be 1 or greater".into()));
    assert_eq!(
        (nonnegative_int("-0"), positive_int("-0").is_err()),
        (Ok(0.into()), true)
    );
    assert_eq!(nonnegative_int("18446744073709551615"), Ok(u64::MAX.into()));
    for over in [
        "18446744073709551616",
        "340282366920938463463374607431768211457",
    ] {
        let number = nonnegative_int(over).unwrap();
        assert_eq!(number.to_string(), over);
        assert_eq!(category_ids(over), Ok(vec![number]));
    }
    for bad in ["0G", "0.5B", "1XB", "-1", "NaN", "5.", ".5", "B"] {
        assert!(size_to_bytes(bad).is_err(), "{bad}")
    }
    assert_eq!(size_to_bytes("12"), Ok((12u64 << 30).into()));
    assert_eq!(size_to_bytes(" 4.5GB "), Ok((9u64 << 29).into()));
    assert_eq!(size_to_bytes("3.0000000000000000001B"), Ok(4.into()));
    assert_eq!(size_to_bytes("700M"), Ok((700u64 << 20).into()));
    assert_eq!(size_to_bytes("1024 KiB"), Ok((1u64 << 20).into()));
    // Decimal's 28-digit half-even product precedes the ceiling.
    for (text, bytes) in [
        ("0.99999999999999999999999999999B", 1),
        ("1.00000000000000000000000000001b", 1),
        ("2.0000000000000000000000000005b", 2),
        ("2.00000000000000000000000000051b", 3),
        ("10\x0bK", 10 << 10),
        ("10\u{212a}", 10 << 10),
        ("\x1c4.5GB\x1c", 9 << 29),
    ] {
        assert_eq!(size_to_bytes(text), Ok(bytes.into()), "{text:?}");
    }
    for (text, expected) in [
        ("18446744073709551615.5b", "18446744073709551616"),
        (
            "340282366920938463463374607431768211457B",
            "340282366920938463463374607400000000000",
        ),
        (
            "99999999999999999999999999999B",
            "100000000000000000000000000000",
        ),
    ] {
        assert_eq!(size_to_bytes(text).unwrap().to_string(), expected);
    }
    assert!(
        size_to_bytes("10 é")
            .unwrap_err()
            .starts_with("must be a number")
    );
    assert_eq!(
        category_ids("MOVIE, movies, tv, 5000, software,0,xxx,games,audio,book,other"),
        Ok([2000, 5000, 4000, 0, 6000, 1000, 3000, 7000, 8000]
            .map(Magnitude::from)
            .to_vec())
    );
    for bad in ["movies,", "wat", "-1"] {
        assert!(category_ids(bad).is_err())
    }
    assert!("nope".parse::<ProtocolFilter>().is_err());
    assert!("nope".parse::<SortOrder>().is_err());
    // Python strips str.isspace and casefolds before matching a name.
    assert_eq!("ſeeders".parse(), Ok(SortOrder::Seeders));
    assert_eq!("\x1cANY\u{2029}".parse(), Ok(ProtocolFilter::Any));
    assert_eq!(
        category_ids("bookſ, \x1ctv"),
        Ok(vec![7000.into(), 5000.into()])
    );
    for (part, quoted) in [("\u{200b}tv", "'\\u200btv'"), ("it's", "\"it's\"")] {
        assert!(
            category_ids(part)
                .unwrap_err()
                .starts_with(&format!("{quoted} is neither"))
        );
    }
    assert!(parse_resolution("480p").is_err());
    assert_eq!(
        parse_resolution("ſd")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["SD"]
    );
    assert_eq!(
        parse_resolution(" SD ,2160p,sd")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["2160p", "SD"]
    );
    use ProtocolFilter::*;
    use SortOrder::*;
    for (p, search, browse) in [
        (Torrent, Quality, Seeders),
        (Any, Newest, Seeders),
        (Usenet, Newest, Newest),
    ] {
        assert_eq!(default_sort_order(p, false), search);
        assert_eq!(default_sort_order(p, true), browse);
    }
}

#[test]
fn payload_distinguishes_empty_malformed_and_partial_rows() {
    for body in [
        Value::Null,
        json!(0),
        json!(""),
        json!({"private":"fixture-body"}),
    ] {
        for e in [
            parse_search_payload(&body).unwrap_err(),
            parse_indexer_payload(&body).unwrap_err(),
        ] {
            assert!(e.contains("expected a JSON list"));
            assert!(!e.contains("fixture-body"));
        }
    }
    let invalid = json!([{},{"id":"fixture-private-body","title":" \u{1c} "}]);
    for e in [
        parse_search_payload(&invalid).unwrap_err(),
        parse_indexer_payload(&invalid).unwrap_err(),
    ] {
        assert!(e.contains("skipped 2 invalid"));
        assert!(!e.contains("fixture-private-body"));
    }
    assert!(parse_search_payload(&json!([])).unwrap().rows.is_empty());
    assert!(parse_indexer_payload(&json!([])).unwrap().rows.is_empty());
    let r=parse_search_payload(&json!([{},{"title":"\u{200b}"},{"title":" good ","size":0,"seeders":true,"indexerId":"1","publishDate":"1999-01-01"}])).unwrap();
    assert_eq!(r.skipped, 2);
    let r = &r.rows[0];
    assert_eq!(r.title, "good");
    assert_eq!(
        (
            r.seeders.as_ref(),
            r.size_bytes.as_ref(),
            r.indexer_id.as_ref(),
            r.published
        ),
        (None, None, None, None)
    );
    let rows = parse_indexer_payload(
        &json!([{"name":"ok","id":4,"enable":false},{"id":1,"enable":1,"name":"bad"}]),
    )
    .unwrap();
    assert_eq!(rows.skipped, 1);
    assert!(!rows.rows[0].enabled);
}

#[test]
fn only_conflicting_indexers_are_not_an_empty_success() {
    let err = parse_indexer_payload(&json!([
        {"id": 1, "name": "Alpha", "enable": true},
        {"id": 1, "name": "Beta", "enable": true}
    ]))
    .unwrap_err();
    assert!(err.contains("skipped 2 invalid indexer rows"), "{err}");
}

#[test]
fn first_named_category_and_utc_boundaries() {
    for (categories, name) in [
        (
            json!([{"id":2000,"name":"Movies"},{"name":null}]),
            Some("Movies"),
        ),
        (json!([{"id":100467},{"name":"TV"}]), Some("TV")),
        (Value::Null, None),
        (json!("Movies"), None),
        (json!(2000), None),
        (json!([]), None),
        (json!([{"id":1}]), None),
        (json!([{"name":"  "}]), None),
        (json!([7]), None),
    ] {
        let r = release(json!({"title":"Fixture","categories":categories,"files":0,"leechers":12}));
        assert_eq!(r.category.as_deref(), name);
        assert_eq!((r.files, r.leechers), (None, Some(12.into())));
    }
    for date in ["0001-01-01T00:00:00+01:00", "9999-12-31T23:59:59-01:00"] {
        assert!(
            release(json!({"title":"Fixture","publishDate":date}))
                .published
                .is_none()
        );
    }
    let r = release(json!({"title":"Fixture","publishDate":"2024-06-06T10:23:45.030+02:00"}));
    assert_eq!(
        projection(JsonRow::new(1, &r, None, None))["publishDate"],
        "2024-06-06T08:23:45.030000+00:00"
    );
}

#[test]
fn publish_dates_follow_python_fromisoformat() {
    let published = |date: &str| {
        let r = release(json!({"title":"Fixture","publishDate":date}));
        projection(JsonRow::new(1, &r, None, None))["publishDate"].clone()
    };
    for (date, utc) in [
        ("20240606T102345Z", "2024-06-06T10:23:45+00:00"),
        ("2024-06-06x10:23", "2024-06-06T10:23:00+00:00"),
        ("2024-06-06é10:23", "2024-06-06T10:23:00+00:00"),
        (
            "2024-06-06T10:23:45,5-05",
            "2024-06-06T15:23:45.500000+00:00",
        ),
        ("2024-06-06T10:23+0530", "2024-06-06T04:53:00+00:00"),
        ("2024-W23-4T12:00", "2024-06-06T12:00:00+00:00"),
        ("2024W234", "2024-06-06T00:00:00+00:00"),
        (
            "2024-06-06T10:23:45.1234567891",
            "2024-06-06T10:23:45.123456+00:00",
        ),
        ("2024-06-06T120000.5", "2024-06-06T12:00:00.500000+00:00"),
        ("2024-06-06T12:00:00.+01", "2024-06-06T11:00:00+00:00"),
        ("2024-12-31T24:00", "2025-01-01T00:00:00+00:00"),
        // CPython rolls 24:00 past a zero day or month before validating them.
        ("2024-00-00T24:00", "2024-01-01T00:00:00+00:00"),
        ("2024-02-00T24:00", "2024-02-01T00:00:00+00:00"),
        ("20240000T24", "2024-01-01T00:00:00+00:00"),
        ("2024-06-06T12:00+00:00:00.5", "2024-06-06T12:00:00+00:00"),
        (
            "2024-06-06T12:00-23:59:59.999999",
            "2024-06-07T11:59:59.999999+00:00",
        ),
        ("1999-12-31T23:30-01:00", "2000-01-01T00:30:00+00:00"),
        (
            "2024-03-01T00:00:00+00:00:01.000001",
            "2024-02-29T23:59:58.999999+00:00",
        ),
        (
            "9999-12-31T23:59:59.999999Z",
            "9999-12-31T23:59:59.999999+00:00",
        ),
    ] {
        assert_eq!(published(date), utc, "{date}");
    }
    for date in [
        "2024-12-31T24:00:01",
        "2024-02-30T24:00",
        "2024-00-01T24:00",
        "2024-13-00T24:00",
        "2024-00-00T23:00",
        "0000-00-00T24:00",
        "2024-06-06T12:00+24:00",
        "2024-06-06T12:00:60",
        "2024-06-0612",
        "2000-01-01T00:30+01:00",
        "9999-12-31T23:59:59.999999-00:01",
        "9999-12-31T24:00",
        "2020-W01-8",
    ] {
        assert_eq!(published(date), Value::Null, "{date}");
    }
    let day = |s: &str| parse_date(s).map(|d| d.to_string());
    for (text, want) in [
        ("0001-01-01", Some("0001-01-01")),
        ("0001-W01-1", Some("0001-01-01")),
        ("1900-02-29", None),
        ("2000-02-29", Some("2000-02-29")),
        ("20200101xx", Some("2020-01-01")),
        ("2020W011ab", Some("2019-12-30")),
        ("2020W01", Some("2019-12-30")),
        ("2020-W53-1", Some("2020-12-28")),
        ("9999-W52-5", Some("9999-12-31")),
        ("2021-W53", None),
        ("9999-W52-6", None),
        ("2020-W01-0", None),
        ("2020-01-01 ", None),
    ] {
        assert_eq!(day(text).as_deref(), want, "{text}");
    }
}

#[test]
fn normalizes_or_isolates_every_valid_magnet_claim() {
    let h = "11".repeat(20);
    let h2 = "22".repeat(20);
    let b32 = "CEIRCEIRCEIRCEIRCEIRCEIRCEIRCEIR";
    let base = release(
        json!({"title":"Fixture","protocol":"torrent","infoHash":h,"guid":"listing","indexerId":1}),
    );
    let magnet = format!("MAGNET:?xt=urn%3Abtih%3A{h}");
    let mirror = release(json!({"title":"Mirror","guid":magnet,"indexerId":2}));
    assert_eq!(mirror.grab_target(), Some((&2.into(), magnet.as_str())));
    for (claims, same) in [
        (vec![b32], true),
        (vec![h.as_str(), h2.as_str()], false),
        (vec![h2.as_str()], false),
        (vec!["short"], true),
    ] {
        let mut first = base.clone();
        first.magnet_url = Some(format!(
            "magnet:?{}",
            claims
                .iter()
                .map(|h| format!("xt=urn:btih:{h}"))
                .collect::<Vec<_>>()
                .join("&")
        ));
        assert_eq!(first.content_key() == mirror.content_key(), same);
        if same && claims != ["short"] {
            first.info_hash = None;
            assert!(first.content_key() == mirror.content_key());
            first.magnet_url = None;
            first.info_hash = Some(b32.into());
            assert!(first.content_key() == mirror.content_key())
        }
    }
    assert_eq!(base.grab_target(), Some((&1.into(), "listing")));
    let mut conflict = base.clone();
    conflict.magnet_url = Some(format!("magnet:?xt=urn:btih:{h2}"));
    let ck = conflict.content_key();
    assert!(ck.is_some());
    let variants = [
        Release {
            magnet_url: None,
            ..conflict.clone()
        },
        Release {
            info_hash: Some(h2.clone()),
            ..conflict.clone()
        },
        Release {
            info_hash: None,
            magnet_url: None,
            ..conflict.clone()
        },
        Release {
            indexer_id: Some(3.into()),
            ..conflict.clone()
        },
        Release {
            magnet_url: Some(format!("magnet:?xt=urn:btih:{}", "33".repeat(20))),
            ..conflict.clone()
        },
        Release {
            download_url: Some(format!("magnet:?xt=urn:btih:{}", "33".repeat(20))),
            ..conflict.clone()
        },
        Release {
            title: "Other title".into(),
            ..conflict.clone()
        },
    ];
    let keys: std::collections::HashSet<_> = std::iter::once(&conflict)
        .chain(&variants)
        .map(Release::content_key)
        .collect();
    assert_eq!(keys.len(), 8);
    assert!(
        Release {
            seeders: Some(99.into()),
            ..conflict.clone()
        }
        .content_key()
            == ck
    );
    assert!(
        Release {
            info_hash: Some(h2),
            magnet_url: Some(format!("magnet:?xt=urn:btih:{h}")),
            ..conflict.clone()
        }
        .content_key()
            == ck
    );
    assert!(
        Release {
            indexer_id: None,
            ..conflict
        }
        .content_key()
        .is_none()
    );
    let invalid = Release {
        info_hash: Some("invalid".into()),
        ..base
    };
    assert!(
        invalid.content_key()
            != Release {
                indexer_id: Some(3.into()),
                ..invalid.clone()
            }
            .content_key()
    );
    assert!(
        invalid.content_key()
            != Release {
                title: "different".into(),
                ..invalid.clone()
            }
            .content_key()
    );
    assert!(
        invalid.content_key()
            != Release {
                protocol: ReleaseProtocol::Usenet,
                ..invalid.clone()
            }
            .content_key()
    );
    for bad in [
        format!("https://tracker.invalid/?xt=urn:btih:{h}"),
        format!("magnet:?xt=urn:bti\th:{h}"),
    ] {
        assert!(
            invalid.content_key()
                == Release {
                    magnet_url: Some(bad),
                    ..invalid.clone()
                }
                .content_key()
        )
    }
}

/// The typed rows reproduce the CLI fixture without a terminal frontend.
#[test]
fn json_rows_match_the_cli_listing_fixture() {
    let reply: Value = serde_json::from_str(include_str!("cli_json/releases.json")).unwrap();
    let parsed = parse_search_payload(&reply).unwrap();
    assert_eq!(parsed.skipped, 0);
    let archive = Suspicion::Archive("iso");
    let rows: Vec<_> = parsed
        .rows
        .iter()
        .enumerate()
        .map(|(index, r)| {
            let library = (index == 0).then_some("Example Film (2012)");
            let suspect = archive_token(&r.title).map(|_| &archive);
            JsonRow::new(index + 1, r, library, suspect)
        })
        .collect();
    let mut out = Vec::new();
    trova::json_listing::write_listing(&mut out, &rows).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        include_str!("cli_json/listing.json")
    );
    let mut empty = Vec::new();
    trova::json_listing::write_listing(&mut empty, &[]).unwrap();
    assert_eq!(empty, b"[]\n");
}

#[test]
fn grab_targets_and_secret_free_projection() {
    let guid = "https://tracker.invalid/download?passkey=fixture-private-guid";
    let r = release(
        json!({"title":"Film","guid":guid,"indexerId":2,"seeders":0,"protocol":"torrent","infoUrl":guid,"magnetUrl":guid,"downloadUrl":guid}),
    );
    assert!(!format!("{r:?}").contains("fixture-private-guid"));
    assert_eq!(r.grab_target(), Some((&2.into(), guid)));
    assert_eq!(
        projection(JsonRow {
            languages: vec!["English"],
            ..JsonRow::new(3, &r, Some("Film (2022)"), Some(&Suspicion::Archive("iso")))
        }),
        json!({"position":3,"title":"Film","indexer":"?","protocol":"torrent","seeders":0,"size":null,"publishDate":null,"infoHash":null,"canGrab":true,"inLibrary":true,"libraryMatch":"Film (2022)","suspect":"archive","languages":["English"],"kind":null})
    );
    let shared = Release {
        title: "Different".into(),
        ..r.clone()
    };
    let unusable = Release {
        guid: None,
        ..r.clone()
    };
    let plan = plan_grabs([(4, &shared), (3, &unusable), (1, &r)]);
    assert_eq!(plan.send, [4]);
    assert_eq!(plan.shared, [(1, 4)]);
    assert_eq!(plan.ungrabbable, [3]);
}

#[path = "support/width.rs"]
mod width;

#[test]
fn cell_aware_middle_ellipsis() {
    if width::rerun_for_latest("cell_aware_middle_ellipsis") {
        return;
    }
    let middle = ellipsize_middle;
    for (s, width, want) in [
        ("abcdefghij", 20, "abcdefghij"),
        ("abcdefghij", 7, "abc…hij"),
        ("abcdefghij", 6, "abc…ij"),
        ("ab漢\u{301}", 3, "a…"),
        ("ab\u{200d}cdef", 4, "ab…f"),
        ("x👨\u{200d}👩y", 3, "x…y"),
    ] {
        assert_eq!(middle(s, width), want)
    }
    for limit in [3, 4, 5, 7, 9] {
        let r = middle("日本語のテキスト", limit);
        assert!(cell_len(&r) <= limit);
        assert_eq!(r.matches('…').count(), 1);
        assert_eq!(r.starts_with('日'), limit >= 4);
        assert_eq!(r.ends_with('ト'), limit >= 5);
    }
    assert_eq!(
        middle(&"e\u{301}".repeat(10), 5),
        "e\u{301}e\u{301}…e\u{301}e\u{301}"
    );
    assert_eq!(middle("abc", 1), "a");
    // Rich measures the value with joiners and VS16, then cuts per character.
    for (s, limit, cells, end, mid) in [
        (
            "👍\u{1f3fb}abcdef",
            5,
            8,
            "👍\u{1f3fb}ab…",
            "👍\u{1f3fb}…ef",
        ),
        ("a\x1bbcdef", 3, 6, "a\x1bb…", "a\x1b…f"),
        ("x👨\u{200d}👩yz", 4, 5, "x👨\u{200d}…", "x…z"),
        (
            "#\u{fe0f}#\u{fe0f}#\u{fe0f}",
            4,
            6,
            "#\u{fe0f}#\u{fe0f}#\u{fe0f}…",
            "#\u{fe0f}#\u{fe0f}…#\u{fe0f}",
        ),
        ("ab\u{903}cd", 3, 4, "ab\u{903}…", "a…d"),
        ("a\x00b\x7fcdef", 4, 6, "a\x00b\x7fc…", "a\x00b\x7f…f"),
        ("日本\u{200d}語ab", 5, 6, "日本\u{200d}…", "日…ab"),
        (
            "❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}",
            5,
            6,
            "❤\u{fe0f}❤\u{fe0f}❤\u{fe0f}…",
            "❤\u{fe0f}❤\u{fe0f}…❤\u{fe0f}❤\u{fe0f}",
        ),
    ] {
        assert_eq!(cell_len(s), cells, "{s:?}");
        assert_eq!(
            (ellipsize(s, limit), middle(s, limit)),
            (end.into(), mid.into()),
            "{s:?}"
        );
    }
    assert_eq!(ellipsize("👍\u{1f3fb}", 2), "👍\u{1f3fb}");
}

#[test]
fn compact_sizes_promote_at_rounded_thresholds() {
    let gib = 1u64 << 30;
    let mib = 1u64 << 20;
    for (bytes, want) in [
        (234 * gib / 10, "23.4G"),
        (98 * gib / 10, "9.80G"),
        (450 * mib, "450M"),
        (719 * gib / 10, "71.9G"),
        (9999 * gib / 1000, "10.0G"),
        (9999 * mib / 10, "0.98G"),
        (1200 * gib, "1.17T"),
    ] {
        assert_eq!(compact_size(Some(&bytes.into())), want)
    }
    assert_eq!(human_size(Some(&(gib - 1).into())), "1.00 GiB");
    assert_eq!(human_size(Some(&0.into())), "0 B");
    let wide = nonnegative_int("18446744073709551616").unwrap();
    assert_eq!(human_size(Some(&wide)), "16384.00 PiB");
    let enormous = nonnegative_int(&"9".repeat(4300)).unwrap();
    assert_eq!(human_size(Some(&enormous)), "~9.99e+4299 B");
    assert_eq!(compact_size(None), "?");
    assert_eq!(
        terminal_text("é\x1b[31m\u{202e}X\n Y\u{e000}"),
        "é [31m X Y"
    );
    assert_eq!(terminal_lines("ab\tX\x1b\r\n   c\n"), ["ab  X", "   c"]);
}
