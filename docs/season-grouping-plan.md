# Season grouping in fullscreen results

**Status: v1 implemented.** Baseline: trova v0.3.0 (`36e3009`).
Start with one problem: compare the releases for a particular season without
hunting through a table sorted by quality. Keep every eligible listing
reachable and make it obvious which one a key will act on.

[Version folding](terminal.md#fullscreen-controls) already handles clear
film and episode matches. [Encode identity](../src/titles/encode_identity.rs)
deliberately skips packs: a season label is not a file manifest. Two releases
can be worth comparing without being interchangeable. **Group for browsing
only.** Do not broaden duplicate detection, infer ownership, or choose a
download on the user's behalf.

## Design decision

**V1 adds a Season sort to the fullscreen results.** Press `s` to cycle
to Season. Matching packs fold automatically in this sort only.
Keep the default and every other sort unchanged. Switching back
restores the usual table, including existing film and episode folds. Do not
add a separate grouped/raw mode, change `g`, or require a model.

The design review found two problems: repeated packs and scattered seasons.
Folding alone still leaves S07, S23 and S03 in quality order. Sorting alone
still makes the user scroll past every release. One explicit choice solves
both without changing what someone using the quality sort sees.

## What the user sees

One level, no new section headers. The first row is a **real release**, not
a summary or a recommendation. The badge counts all matching listings,
including the one shown. Quality, size, seeders, indexer and warning marks describe
that release only. In particular, an unknown quality stays unknown; never borrow the
resolution, seeder count or size of another member.

```text
s season · 5 of 8 shown · 3 packs folded
Collapsed (excerpt)                         Quality          Seed   Size
▸3  Harbor Lights S03 -A                    2160p WEB-DL       70   32G
▸2  Harbor Lights S07 -B                    2160p WEB-DL       64   29G

After z on the first row
▾3  Harbor Lights S03 -A                    2160p WEB-DL       70   32G
 ↳  Harbor Lights (1997) S03 -C             1080p BluRay       51    8G
 ↳  Harbor Lights S03 -G                     720p WEB-DL       42    4G
▸2  Harbor Lights S07 -B                    2160p WEB-DL       64   29G
```

- `z` on any member toggles that fold. On explicit collapse, land on
  its head. `g`/`G` remain first/last. Keep text entry, dialogs and
  Up Next bindings unchanged.
- `Enter` opens full listing details; `c`/`o` act on that listing.
  `Space` marks only that listing and retains current movement. `a` marks
  grabbable rows in the visible projection (including rows below the
  viewport), never folded siblings. `A` clears all marks.
- `d` reviews available picks, including folded ones. With no marks it
  reviews the cursor release. If marks exist but none are available,
  keep the existing warning, not a fallback to the cursor. Confirmation
  still starts on Cancel and reviews a fixed snapshot.

## Reference fixture

Use invented listings with distinct targets and content, equal filter
eligibility and the fixed starting rank below. Letters are test IDs, not
new UI labels.

| ID | Release title | Expected season fold |
| --- | --- | --- |
| A | `Harbor Lights S03 2160p WEB-DL-A` | S03 head |
| B | `Harbor Lights S07 2160p WEB-DL-B` | S07 head |
| C | `Harbor.Lights.(1997).Season.3.S03.1080p.BluRay-C` | under A |
| D | `Harbor Lights S03 Part 1 1080p` | standalone |
| E | `Harbor Lights S03E01 1080p HDTV-E` | not a pack |
| F | `Harbor Lights S07 1080p BluRay-F` | under B |
| G | `Harbor Lights S03 720p WEB-DL-G` | under A |
| H | `Harbor Lights S01-S03 720p` | standalone |

In season order the collapsed rows are **A, B, D, E, H**; expanding A
gives **A, C, G, B, D, E, H**. Expanding B too shows all eight once.
Use a fixed quality order A–H for the projection test, independent of the
parser's quality weights. Separately, shuffle seasons 10, 2 and 1 and
assert 1, 2, 10. Verify the existing quality sort still returns its own
order with no new folds.

## Implementation sequence

Work in order. Each step includes its own regression tests. No screenshot,
live service or previous conversation is required.

### 1. Identify comparable packs

- [x] In [titles](../src/titles/kind.rs), derive optional season evidence
  from the **raw**, bounded title. Require an untruncated parse, a nonempty
  series name and one positive season. Start from `pack_seasons` and
  [season markers](../src/titles/seasons.rs); `Kind::Pack` alone is
  insufficient. Do not relax the parser used by the library. Use
  [media_name](../src/titles/tokens.rs) on the series prefix, not just
  alphanumeric tokens: case and separators may vary, but keep meaningful
  punctuation (`C++` is not `C`), numbers and qualifiers like `US`.
- [x] Resolve a trailing parenthesized or bracketed series year before
  the season marker separately from the name. For each name, count
  distinct explicit years across eligible packs in the whole current
  search snapshot, before local filters and the cap. With zero years,
  group undated titles together; with one, allow an undated match.
  With multiple years, separate the dated series and leave undated rows
  loose. Never strip an ambiguous number from a title. A late second
  year must split the group even if that release is locally hidden.
- [x] Exclude season zero, ranges, multiple seasons, episodes, partial
  packs, bundles, specials, conflicting markers and uncertain parses.
  For additive extras, allow only a clearly delimited terminal
  `+ Extras` on an otherwise eligible pack. Strip that suffix for this
  comparison only, preserve it visibly on the listing, and flag a folded
  group containing extras. `+ Movie`, `+ Extras + Movie` and arbitrary
  bonus material stay loose. No claim that a season is complete.
- [x] Cache only immutable evidence in [ListingFacts](../src/results.rs).
  Don't parse during paint, use the query as proof, add terminal dependencies
  to domain code or make CLI searches pay for a new grouping pass.
- [x] Extend [title tests](../tests/domain_titles_test.rs) with the examples
  above and near misses. Assert both positive **and** negative pairs.
  Existing pack coverage, library checks and exact encode tests must still
  pass without changing their meaning. Before UI work, report the
  fixture's keys, missed matches and rejected shapes. Include a same-year
  pair, a remake, `S03 [S03 Three]`, `S03E01-E06`, `S03 Disc 1`,
  `S03 + Extras`, a bare `Complete Series` and an overlong title.
  Leave unsupported suffixes loose rather than guessing.

Evidence: `comparable_packs_are_not_content_evidence` started with missing
facts and resolver (E0609/E0433). A/C/G resolve to harbor lights, 1997, 3;
B/F to harbor lights, 1997, 7. D/E/H are intentionally excluded. No
reference misses. Unsupported free-text tails stay loose. The benchmark
adds 400 series-season keys across four synthetic indexers.

### 2. Order and fold the surviving rows

- [x] Add Season to the fullscreen [sort cycle](../src/tui/state.rs) and
  [filter choices](../src/tui/controls/choices.rs), not the shared CLI
  sort values. Track it as an explicit TUI choice with quality as the
  underlying sort. Follow existing explicit-sort and reset behavior.
  Show `s season` in the filter line, not a false Quality sort arrow.
- [x] In [RowModel](../src/tui/rows.rs), apply normal filters (including
  title refinement), deduplication, explicit quality ranking and
  `encode_groups` first. In season order only, stably sort these units
  by resolved series name, year and numeric season. Within a season keep
  quality order; put everything without a key afterward in its existing
  relative order. No pairwise title scans or hash-map iteration order.
- [x] Apply the existing group cap **before** the extra season folds.
  Only fold admitted singleton packs; never nest groups. Keep the first
  as the real head, even if it cannot be picked. A singleton has no badge.
  With `--show 2` the fixture admits A and C only: one shown, one folded,
  six excluded. No backfill. Test `+` and `-` on the pre-fold cap.
  Filtering down to C shows C alone; expansion never bypasses a filter.
- [x] Keep canonical capped groups for picks and counts. Project visible
  rows by index. Use a distinct display key (resolved series, season),
  not a position, head ID or fake `EncodeIdentity`. Start season folds
  collapsed, without the existing dominant-encode auto-open heuristic.
  Keep manual choices for the same key across refinements and sort changes
  in this search. Clear stale choices on ambiguous splits.

Evidence: `season_projection_caps_before_folding_and_keeps_exact_picks`
(initial E0609, missing sort) exercises 8 → 5 → 7 → 8 and the two-unit cap.
`season_order_is_numeric_and_hidden_remakes_split_undated_rows` covers
1/2/10, sort restoration and a locally hidden second year.

### 3. Connect the table, controls and review

- [x] Thread the display key through [view restoration](../src/tui/app/results.rs)
  and cursor anchoring. On streamed refresh, follow the exact surviving
  listing. If a new pack would fold the cursor's current release out
  of sight, expand that season and keep the cursor on the same release,
  including on row one. Otherwise preserve existing top-follow and mirror
  fallback behavior. This protects immediate copy/open actions. Never
  transfer a mark. Restore expansion, marks, cursor, scroll and details on
  cancellation or dismissed failure. Start fresh on a new successful search.
- [x] In the [table](../src/tui/table_view.rs), [summary](../src/tui/lines.rs)
  and [footer](../src/tui/app/view.rs), distinguish season candidates from
  encode versions. Use `z expand 3 S03 packs`, not “3 versions”. Split
  folded counts by kind where space permits, else `N folded`. Assert
  **shown + folded + excluded = received** at every step; badges count
  admitted members including the head. Show folded picks separately from a
  mark on the head. No extra line or column: keep the gutter aligned and
  season, extras and pick cues legible at 80, 100, 120 and 160 columns
  without relying on color. Test Unicode, long titles, empty results,
  resize without reranking, and mouse hit testing.
- [x] Keep [listing, content and grab-target identity](architecture.md#which-release-is-this)
  unchanged. [Grab review](../src/tui/dialogs/grab.rs) currently passes
  `ResultRow.group` to `duplicate_media_counts`. Feed it only strict encode
  evidence, never a season key. Preserve the pre-fold order of `picked()`:
  changing visual adjacency must not change which listing represents a
  shared target or the order of a confirmed batch. In Season sort, if
  multiple reviewed targets share a key, show a separate “same season”
  advisory, not an exact-duplicate warning. Never suppress a pick.
- [x] Exercise [exact picks](../tests/tui_e2e/identity.rs) with two gated
  indexers in both arrival orders. Pick an alternate, fold, re-sort and
  review. Assert the precise selected title and fake POST target, never
  the head by substitution. Cover repeated targets, conflicting hashes,
  unavailable marks, a late result during review and completion while a
  view is saved. No grab before confirmation; no repeated submission
  on redraw. Assert identical final grouping and order for a fixed
  discovery order regardless of arrival order; cursor-driven expansion
  is view state, not membership.
- [x] Update [help](../src/tui/dialogs/help.rs), [terminal controls](terminal.md)
  and [changelog](../CHANGELOG.md) with the actual defaults, keys, badge
  counts and scope of actions. No change to CLI output, JSON, configuration,
  library matching, providers or unattended grabs.

Evidence: the original projection lacked the pack badge and summary.
`season_folds_follow_streamed_cursor_and_submit_only_the_reviewed_pack`
checks both arrival orders, all four widths, no-color, mouse and the exact
loopback POST. `late_head_does_not_rewrite_review_or_resurrect_a_saved_pick`
covers completion during replacement; `season_mixed_table_counts_and_marks_survive_resize_and_failed_search`
covers a 12-member fold, an episode fold, empty and unavailable selections,
dismissed failure and a fresh search. The shared-target regression keeps
conflicting claims distinct; the ungrabbable head stays first.

Design review: show +E only while collapsed, distinguish hidden pack picks,
explain badges in help and name each repeated season with its count in
review. Keep the existing visible-row column fitting (metadata may move on
expansion); measuring hidden titles during redraw would defeat part of the
saving. Follow a keyed first-row pack across updates even when it stays
visible: this preserves immediate actions and leaves ordinary top-follow
unchanged for other rows.

### Measurement notes

The reference keyboard path is `s` to Season, `z`, `j`, Space, `z`, `d`.
Both arrival orders reviewed and sent the alternate, never its head. On
the mixed 17-row fixture the collapsed projection shows 4, with 12 packs
and one version folded. With 1,600 pack listings, both modes admit 500;
Season shows 125 and folds 375. These are different admitted sets: the
cap follows the selected sort.

Two quiet baseline runs of the benchmark executable and three first-review
`just bench` runs gave these median times in ms (last batch/snapshot):

| Pack fixture | Before | Season |
| --- | ---: | ---: |
| Analysis, 400 new | 248.1 | 288.6 |
| Derive, 1,600 received | 1.5 | 1.3 |
| Title refinement | 1.55 | 1.8 |
| Prepare 80 / 100 | 2.8 / 4.4 | 1.4 / 0.83 |
| Prepare 120 / 160 | 2.95 / 4.15 | 0.79 / 0.78 |

Runs varied substantially; the first two baseline `just bench` invocations
overlapped compilation and are not used for timing. These measurements
exclude terminal I/O. No false joins or missed pairs in A–H; D/E/H are
intentional exclusions. Independent synthetic probes found seven misses
outside the reference: DDP5.1/H.264 with a mixed-case group, x264-playWEB,
AMZN, 10bit, REPACK, trailing [rartv] and a spaced dash after S03.
Keep these loose until tested against ambiguous counterexamples.

Review also reproduced a fold closing when the first dated pack arrived.
`first_dated_pack_preserves_manual_expansion_until_a_remake_arrives`
guards migration to a unique year and invalidation on a second year.

## Verification and handoff

Use [synthetic fixtures and loopback services](../CONTRIBUTING.md#local-checks)
only. Never run live searches or grabs. Record the failing example before
each behavior change; keep the regression when it passes. From the repo root:

```sh
cargo test --locked --test domain_titles_test
cargo test --locked --lib
cargo test --locked --test tui_e2e_test --test tui_layout_test --test tui_pty_test
just verify
cargo test --locked --no-default-features
cargo check --locked --no-default-features --features terminal --all-targets
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps --document-private-items
```

Compare repeated `just bench` runs on the same idle machine before and
after. The existing [benchmark](../src/tui/bench.rs) covers films and
episodes, not packs. Add a separate pack-heavy fixture and report analysis,
derivation, refinement and redraw preparation separately. Don't infer
terminal latency from CPU timings. Include the fixture counts, narrow and
wide renders, checks and any limitations in the handoff.

## Stop after v1 and measure

Compare the same synthetic broad search with and without season folding.
Report rows saved, missed pairs, false groupings, and whether a user can
find and review a specified alternate with the keyboard. Report misses
separately from intentional exclusions. Fix false groupings before seeking
more matches. No telemetry or captured provider data.

These are separate proposals, not v1 dependencies:

- Evaluate a global expand shortcut, identical multi-season sets,
  overlap warnings and separate sections for episodes, collections,
  films/specials and unclassified releases only after the comparison.
- If users need coverage, show library evidence for missing, partial or
  owned seasons, with an unknown state. A pack title alone proves none of
  these. Evaluate existing [ranking preferences](configuration.md#ranking)
  before proposing another score.
- Revisit AI only if many genuinely ambiguous names remain after trying
  simple parser rules. Compare an opt-in local annotation model
  against that baseline on held-out synthetic titles. Measure false joins,
  useful matches and latency. Keep results usable without it. Suggestions
  must be dismissible and never affect membership, order, picks,
  ownership or submission. No cloud fallback, raw title logs or persistent
  cache by default. Natural-language search is a separate problem.
