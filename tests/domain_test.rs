#[path = "domain/ranking.rs"]
mod ranking;

use find_torrent::{formatting::*, models::*};
use serde_json::{Value, json};

fn release(v: Value) -> Release {
    Release::from_payload(&v).unwrap()
}

#[test]
fn option_values_and_search_defaults() {
    for bad in ["0", "-3", "", "two"] {
        assert!(positive_int(bad).is_err())
    }
    assert!(nonnegative_int("-1").is_err());
    for bad in ["0G", "0.5B", "1XB", "-1", "NaN", "5.", ".5", "B"] {
        assert!(size_to_bytes(bad).is_err(), "{bad}")
    }
    assert_eq!(size_to_bytes("12"), Ok(12 << 30));
    assert_eq!(size_to_bytes(" 4.5GB "), Ok(9 << 29));
    assert_eq!(size_to_bytes("3.0000000000000000001B"), Ok(4));
    assert_eq!(size_to_bytes("700M"), Ok(700 << 20));
    assert_eq!(size_to_bytes("1024 KiB"), Ok(1 << 20));
    assert_eq!(
        category_ids("MOVIE, movies, tv, 5000, software,0,xxx,games,audio,book,other"),
        Ok(vec![2000, 5000, 4000, 0, 6000, 1000, 3000, 7000, 8000])
    );
    for bad in ["movies,", "wat", "-1"] {
        assert!(category_ids(bad).is_err())
    }
    assert!("nope".parse::<ProtocolFilter>().is_err());
    assert!("nope".parse::<SortOrder>().is_err());
    assert!(parse_resolution("480p").is_err());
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
        (r.seeders, r.size_bytes, r.indexer_id, r.published),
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
        assert_eq!((r.files, r.leechers), (None, Some(12)));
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
        r.as_json(1, None, None, &[], None)["publishDate"],
        "2024-06-06T08:23:45.030000+00:00"
    );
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
    assert_eq!(mirror.grab_target(), Some((2, magnet.as_str())));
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
    let mut conflict = base.clone();
    conflict.magnet_url = Some(format!("magnet:?xt=urn:btih:{h2}"));
    let ck = conflict.content_key();
    assert!(ck.is_some());
    for variant in [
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
            indexer_id: Some(3),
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
    ] {
        assert!(variant.content_key() != ck)
    }
    assert!(
        Release {
            seeders: Some(99),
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
                indexer_id: Some(3),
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

#[test]
fn grab_targets_and_secret_free_projection() {
    let guid = "https://tracker.invalid/download?passkey=fixture-private-guid";
    let r = release(
        json!({"title":"Film","guid":guid,"indexerId":2,"seeders":0,"protocol":"torrent","infoUrl":guid,"magnetUrl":guid,"downloadUrl":guid}),
    );
    assert!(!format!("{r:?}").contains("fixture-private-guid"));
    assert_eq!(r.grab_target(), Some((2, guid)));
    assert_eq!(
        r.as_json(
            3,
            Some("Film (2022)"),
            Some("archive"),
            &["English".into()],
            None
        ),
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

#[test]
fn cell_aware_middle_ellipsis() {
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
    use unicode_width::UnicodeWidthStr;
    for limit in [3, 4, 5, 7, 9] {
        let r = middle("日本語のテキスト", limit);
        assert!(r.width() <= limit);
        assert_eq!(r.matches('…').count(), 1);
        assert_eq!(r.starts_with('日'), limit >= 4);
        assert_eq!(r.ends_with('ト'), limit >= 5);
    }
    assert_eq!(
        middle(&"e\u{301}".repeat(10), 5),
        "e\u{301}e\u{301}…e\u{301}e\u{301}"
    );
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
        assert_eq!(compact_size(Some(bytes)), want)
    }
    assert_eq!(human_size(Some(gib - 1)), "1.00 GiB");
    assert_eq!(human_size(Some(0)), "0 B");
    assert_eq!(compact_size(None), "?");
    assert_eq!(
        terminal_text("é\x1b[31m\u{202e}X\n Y\u{e000}"),
        "é [31m X Y"
    );
    assert_eq!(terminal_lines("ab\tX\x1b\r\n   c\n"), ["ab  X", "   c"]);
}
