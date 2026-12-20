//! Listing, content and grab-target identity, observed through the shared
//! results pipeline and grab planning rather than the keys themselves.
use serde_json::{Value, json};
use trova::models::{ProtocolFilter, Release, SortOrder, plan_grabs};
use trova::results::{ExclusionReason, Filters, Overlays, filter_results};

const HEX: &str = "abababababababababababababababababababab";
const BASE32: &str = "VOV2XK5LVOV2XK5LVOV2XK5LVOV2XK5L";
const OTHER: &str = "2222222222222222222222222222222222222222";

fn merged(mut base: Value, extra: Value) -> Value {
    let fields = base.as_object_mut().unwrap();
    fields.extend(extra.as_object().unwrap().clone());
    base
}

fn release(fields: Value) -> Release {
    let defaults = json!({"protocol": "torrent", "seeders": 20, "title": "Fixture.2020.1080p"});
    Release::from_payload(&merged(defaults, fields)).unwrap()
}

fn listing_order() -> Filters {
    Filters {
        protocol_filter: ProtocolFilter::Any,
        sort_order: SortOrder::Prowlarr,
        ..Filters::default()
    }
}

/// Positions of the displayed rows and the number folded as duplicates.
fn shown(rows: &[Release]) -> (Vec<usize>, usize) {
    let out = filter_results(rows, &listing_order(), Overlays::default());
    let folded = out.count(ExclusionReason::Duplicate);
    (out.kept, folded)
}

/// Every rotation of `items`, each also reversed.
fn reorderings<T: Clone>(items: &[T]) -> impl Iterator<Item = Vec<T>> + '_ {
    (0..items.len()).flat_map(move |n| {
        let mut rotated = items.to_vec();
        rotated.rotate_left(n);
        let mut reversed = rotated.clone();
        reversed.reverse();
        [rotated, reversed]
    })
}

#[test]
fn every_hash_spelling_folds_one_content_but_keeps_each_grab_target() {
    let magnet = |hash: &str| format!("magnet:?dn=Fixture&xt=urn:btih:{hash}&tr=x");
    let spellings = [
        json!({"infoHash": HEX}),
        json!({"infoHash": HEX.to_uppercase()}),
        json!({"infoHash": BASE32}),
        json!({"infoHash": BASE32.to_lowercase()}),
        json!({"magnetUrl": magnet(BASE32)}),
        json!({"downloadUrl": format!("MAGNET:?xt=URN%3ABTIH%3A{HEX}")}),
        json!({"guid": magnet(HEX)}),
        // A redundant claim for the same hash is not a conflict.
        json!({"infoHash": BASE32, "magnetUrl": magnet(HEX)}),
    ];
    let rows: Vec<_> = spellings
        .into_iter()
        .enumerate()
        .map(|(i, claim)| {
            let target = json!({"title": format!("Mirror.{i}.2020.1080p"),
                "indexerId": i + 1, "guid": format!("listing-{i}")});
            release(merged(target, claim))
        })
        .collect();
    for order in reorderings(&rows) {
        // One content row, represented by whichever mirror ranks first.
        assert_eq!(shown(&order), (vec![0], rows.len() - 1));
        let plan = plan_grabs(order.iter().enumerate());
        assert_eq!(plan.send, (0..rows.len()).collect::<Vec<_>>());
        assert!(plan.shared.is_empty() && plan.ungrabbable.is_empty());
    }
    // A usenet row with the same hash is a different listing, not a mirror.
    let mut mixed = rows[..1].to_vec();
    mixed.push(release(
        json!({"protocol": "usenet", "infoHash": HEX, "indexerId": 9, "guid": "nzb"}),
    ));
    assert_eq!(shown(&mixed), (vec![0, 1], 0));
}

#[test]
fn absent_or_conflicting_hash_claims_identify_only_the_listing() {
    let both = json!({"indexerId": 1, "guid": "x", "infoHash": HEX,
        "magnetUrl": format!("magnet:?xt=urn:btih:{OTHER}")});
    let conflicting = release(both.clone());
    let first_claim = release(json!({"indexerId": 2, "guid": "y", "infoHash": HEX}));
    let second_claim = release(json!({"indexerId": 3, "guid": "z", "infoHash": OTHER}));
    // Conflicting claims never fold with a row holding either hash.
    for order in reorderings(&[conflicting.clone(), first_claim, second_claim]) {
        assert_eq!(shown(&order), (vec![0, 1, 2], 0));
    }

    // The same listing returned twice folds; retitling it does not.
    let retitled = release(merged(both, json!({"title": "Fixture.2020.720p"})));
    assert_eq!(
        shown(&[conflicting.clone(), conflicting.clone()]),
        (vec![0], 1)
    );
    assert_eq!(
        shown(&[conflicting.clone(), retitled.clone()]),
        (vec![0, 1], 0)
    );
    // Still one grab target: the repeat and the retitled copy are shared.
    let plan = plan_grabs([(0, &conflicting), (1, &retitled), (2, &conflicting)]);
    assert_eq!((plan.send, plan.shared), (vec![0], vec![(1, 0), (2, 0)]));

    // An invalid hash is no claim: equal titles on two targets stay apart.
    let invalid =
        |id: u64| release(json!({"indexerId": id, "guid": "g", "infoHash": "not-a-hash"}));
    assert_eq!(shown(&[invalid(1), invalid(2)]), (vec![0, 1], 0));

    // Without a hash or a grab target nothing identifies a row.
    let anonymous = release(json!({"title": "Fixture.2020.1080p"}));
    let rows = [anonymous.clone(), anonymous.clone()];
    assert_eq!(shown(&rows), (vec![0, 1], 0));
    let plan = plan_grabs(rows.iter().enumerate());
    assert_eq!((plan.send.len(), plan.ungrabbable), (0, vec![0, 1]));
}

#[test]
fn a_grabbable_mirror_represents_content_in_any_position() {
    let unreachable = release(json!({"infoHash": HEX, "guid": "no-indexer"}));
    let reachable = release(json!({"infoHash": BASE32, "indexerId": 4, "guid": "g"}));
    let also = release(json!({"infoHash": HEX.to_uppercase(), "indexerId": 5, "guid": "h"}));
    for order in reorderings(&[unreachable, reachable, also]) {
        let (kept, folded) = shown(&order);
        assert_eq!((kept.len(), folded), (1, 2));
        let first_grabbable = order.iter().position(Release::can_grab).unwrap();
        // Ties among grabbable mirrors go to the earlier position (intentional).
        assert_eq!(kept, [first_grabbable]);
    }
}

#[test]
fn the_first_pick_of_each_grab_target_is_the_one_sent() {
    let target_a = || json!({"indexerId": 1, "guid": "a"});
    // Picks 0 and 1 share a grab target but not content; 2 and 3 share a
    // target; 4 shares content with 0 through a different target.
    let picks = [
        release(merged(target_a(), json!({"infoHash": HEX}))),
        release(merged(
            target_a(),
            json!({"title": "Other.2020.720p", "infoHash": OTHER}),
        )),
        release(json!({"indexerId": 2, "guid": "b"})),
        release(json!({"indexerId": 2, "guid": "b", "title": "Retitled"})),
        release(json!({"indexerId": 3, "guid": "c", "infoHash": BASE32})),
        release(json!({"guid": "no-indexer"})),
    ];
    // Distinct content is listed separately even under one grab target.
    assert_eq!(shown(&picks[..2]), (vec![0, 1], 0));
    assert_eq!(shown(&[picks[0].clone(), picks[4].clone()]), (vec![0], 1));

    // Pick order decides which listing is sent for a shared target.
    let plan = plan_grabs(picks.iter().enumerate());
    assert_eq!(
        (plan.send, plan.shared),
        (vec![0, 2, 4], vec![(1, 0), (3, 2)])
    );
    let plan = plan_grabs(picks.iter().enumerate().rev());
    assert_eq!(
        (plan.send, plan.shared),
        (vec![4, 3, 1], vec![(2, 3), (0, 1)])
    );
    assert_eq!(plan.ungrabbable, [5]);

    let mut orders = vec![Vec::new()];
    for n in 0..picks.len() {
        orders = orders
            .into_iter()
            .flat_map(|order: Vec<usize>| {
                (0..=order.len()).map(move |at| {
                    let mut next = order.clone();
                    next.insert(at, n);
                    next
                })
            })
            .collect();
    }
    assert_eq!(orders.len(), 720);
    let target = |i: usize| picks[i].grab_target().map(|(id, guid)| (id.clone(), guid));
    for order in orders {
        let plan = plan_grabs(order.iter().map(|&i| (i, &picks[i])));
        let first = |i: usize| *order.iter().find(|&&j| target(j) == target(i)).unwrap();
        let expected_send: Vec<_> = order
            .iter()
            .copied()
            .filter(|&i| target(i).is_some() && first(i) == i)
            .collect();
        let expected_shared: Vec<_> = order
            .iter()
            .copied()
            .filter(|&i| target(i).is_some() && first(i) != i)
            .map(|i| (i, first(i)))
            .collect();
        assert_eq!(plan.send, expected_send, "{order:?}");
        assert_eq!(plan.shared, expected_shared, "{order:?}");
        assert_eq!(plan.ungrabbable, [5], "{order:?}");
        // Exactly one send per grab target, whatever the pick order.
        let mut sent: Vec<_> = plan.send.iter().map(|&i| target(i)).collect();
        sent.sort();
        assert_eq!(sent, [target(0), target(2), target(4)], "{order:?}");
    }
}
