# trova architecture and release plan

For the current design and test locations, see the
[contributor map](architecture.md#contributor-map). For the boundary between
supported automation and historical behavior, see
[compatibility](compatibility.md#maintenance-decisions).

The review covered `92ad39b` (0.1.0). The project was renamed to `trova` in
`28095b3` (0.2.0). The observations below are from the reviewed revision;
recheck them on the current branch. If a bug is already fixed, confirm test
coverage rather than changing working code.

Milestone 1 is the proposed pre-release work. Milestones 2–4 are incremental
improvements, not publication requirements. The [distribution checklist](release-readiness.md)
remains separate.

## 1. Fix observable failures first

Use a separate change for each item. For behavioral fixes, demonstrate the
failure on the current binary, then keep the reproducer as a regression test.
Use loopback services, synthetic data and temporary configuration and state.

- [x] **1A. Preserve JSON when diagnostics fail.** Return one valid torrent and
  one `null` from a mock search. Run `trova 'Example Movie' --json` with a
  closed stderr reader and a working stdout. The reviewed binary exited 0
  with zero bytes instead of one JSON row. Extend `tests/support/cli_closed_pipe.py`
  to capture the healthy stream; assert the parsed result, not just the exit
  code, in `tests/cli_blackbox.sh`. Distinguish a failed warning write from a
  broken listing pipe in `src/cli/run.rs` and `src/terminal.rs`. A lost optional
  warning must not suppress the listing. Preserve early stdout closure behavior
  and the existing requested-grab safeguards, including exit 141.
- [x] **1B. Restore warnings with results.** In a PTY, load a partial result,
  start a blocked replacement search and cancel it. The row returned but its
  skipped-release warning disappeared. Derive persistent warnings from the
  displayed outcome in `src/tui/app.rs` and `src/tui/lines.rs`. Test cancellation
  and dismissal of a failed replacement. A successful complete replacement
  must clear the old warning.
- [x] **1C. Search each enabled indexer ID at most once.** Two identical records
  triggered two requests and, for a release without a hash or GUID, two rows.
  Normalize discovery before fanout in `src/client/payload.rs` and `src/client.rs`.
  Specify how conflicting records are rejected or reported as incomplete.
  Test identical and conflicting IDs, name filtering, request counts, stable
  ordering and unattended-grab policy. Do not rely on content folding.
- [x] **1D. Make workspace documentation warning-free.** Replace links to
  private items and disambiguate function/module links in `crates/readline-ffi/src/`
  (`lib.rs`, `editor.rs`). Run the strict documentation check below both with
  and without `--document-private-items`. Add the public docs check and the
  terminal-only feature check to CI.
- [x] **1E. Decide privacy defaults explicitly.** Both features are opt-in.
  Without `history = true`, fullscreen query recall stays in memory. Without
  `airdates = true`, trova sends no show names to TVmaze, disables Up Next
  and skips unaired-episode checks, including for unattended grabs. Existing
  explicit settings still apply. See [setup guidance](setup.md).

**Exit:** the regressions are covered, checks pass, and the defaults are
settled. Review [compatibility](compatibility.md) and document any user-visible
changes in the [changelog](../CHANGELOG.md) before release.

## 2. Share application rules between CLI and TUI

- [x] Move search orchestration out of the terminal feature. Keep typed provider
  errors through aggregation. Model schedule status and incomplete results once;
  frontends choose how to display them. Verify equivalent CLI and TUI searches
  agree on the results and reasons for incompleteness.
- [x] Use one effective filter representation across `src/results.rs`,
  `src/tui/state.rs` and `src/tui/rows.rs`. Keep editable drafts and automatic
  versus explicit preferences separate. Test that local edits never refetch.
- [x] Separate immutable release facts from display spans in `src/results.rs`
  and `src/tui/presentation/title.rs`. Compare cached and uncached decisions.
  Avoid adding unused title analysis to simple CLI listings.
- [x] Move JSON serialization from `src/models.rs` to a typed CLI output model.
  Extract identity, configuration and grab planning as those areas change.
  Verify field names, nulls, numeric values and ordering against JSON fixtures.

**Exit:** a change to a filtering or completeness rule has one implementation
and tests through both frontends. Keep domain code independent of terminals.

## 3. Simplify fullscreen state and redraws

- [x] Give displayed results, selection, expansion and restoration one owner.
  Return derived rows and counts together. Keep notifications separate from
  persistent conditions. Test restoration and selection across reordered replies.
- [x] Separate result changes, width changes and viewport changes. A height-only
  resize should not rerun filtering or sorting. Verify with a focused test and
  compare repeated `just bench` runs on the same machine. The benchmark measures
  CPU work, not terminal paint or interactive latency.
- [x] Move Up Next scheduling, retries, queueing and persistence out of the
  dialog. Reuse a dedicated TVmaze client. Exercise cancellation, rate limits
  and cache behavior with loopback fixtures.
- [x] Make per-row grab states explicit. Preserve the confirmed target snapshot,
  at-most-once submission per target, uncertain outcomes and terminal teardown.

**Exit:** restoration, resize, cancellation and confirmed-grab tests pass without
changing selection semantics or weakening bounded, generation-aware search.

## 4. Reduce maintenance costs selectively

- [x] Separate documented CLI, configuration and JSON contracts from historical
  Python quirks. Evaluate parser, numeric, XML and rendering simplifications
  individually; require compatibility evidence before removing behavior.
- [x] Evaluate the installation cost of GNU Readline against alternatives.
  Keep the isolated FFI boundary unless a replacement passes paste, signal,
  cancellation and terminal-restoration tests.
- [x] Narrow public Rust internals used only by tests and benchmarks. Move
  overlapping assertions to Rust where practical; retain executable, pipe and
  PTY coverage. Add order-independence and identity invariants.
- [x] Keep the README focused on first use. Add a contributor map and examples
  of listing, content and grab-target identity to [architecture](architecture.md).

See the [Readline decision](architecture.md#why-keep-gnu-readline),
[identity examples](architecture.md#which-release-is-this) and
[local test guide](../CONTRIBUTING.md#local-checks).

## Verification

Run focused tests first, then the repository gate for each change. The additional
feature and documentation checks cover configurations outside `just verify`:

```sh
just verify
cargo test --locked --no-default-features
cargo check --locked --no-default-features --features terminal --all-targets
RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps
```
