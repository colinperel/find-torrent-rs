# Architecture

Start at [main.rs](../src/main.rs). The executable selects a terminal
adapter; [cli](../src/cli) parses the request, resolves settings and
dispatches the command. The command-line and fullscreen paths share the
same Prowlarr client and domain rules.

## Contributor map

Start with the behavior you want to change. Exercise the smallest relevant
test first, then run the [repository checks](../CONTRIBUTING.md#local-checks).

| Change | Start here | Verify here |
| --- | --- | --- |
| Flags, precedence, exit status | [arguments](../src/cli/args.rs), [command](../src/cli/run.rs), [settings](../src/config.rs) | [parser](../tests/cli_args.rs), [configuration](../tests/config_test.rs), [executable](../tests/cli_entrypoint_test.rs) |
| Provider data, request order, cancellation | [payload](../src/client/payload.rs), [search](../src/search.rs), [client](../src/client.rs) | [loopback HTTP](../tests/client_test.rs), [streamed views](../tests/tui_e2e) |
| Filters, ranking, duplicates | [rules](../src/results.rs), [identity](../src/models/identity.rs), [table rows](../src/tui/rows.rs) | [domain](../tests/domain_test.rs), [ranking](../tests/domain/ranking.rs), [exact picks](../tests/tui_e2e/identity.rs) |
| JSON or grab selection | [projection](../src/json_listing.rs), [batch plan](../src/models/grab_plan.rs) | [JSON fixtures](../tests/cli_json), [release CLI](../tests/cli_blackbox.sh), [fullscreen grabs](../tests/tui_e2e/grabs.rs) |
| Local library or schedules | [library](../src/library.rs), [TVmaze](../src/airdates.rs), [Up Next](../src/library/up_next.rs) | [synthetic libraries](../tests/domain_library_test.rs), [airdates](../tests/airdates_test.rs), [retry and cache](../src/library/up_next/schedules/tests.rs) |
| Terminal output, editing, teardown | [terminal](../src/terminal.rs), [prompt child](../crates/readline-ffi), [fullscreen](../src/tui/fullscreen.rs) | [layouts](../tests/terminal_test.rs), [prompt PTY](../tests/terminal_prompt_test.rs), [fullscreen PTY](../tests/tui_pty_test.rs) |

The Rust crate is not a stable SDK. Keep domain rules usable without
`terminal`; don't export controllers just to inspect them in tests.
Fullscreen [unit tests](../src/tui/tests.rs) exercise the internal types
directly. The [integration harness](../tests/tui_harness) drives `App`
through `Launch` and `LinkSession`. The row example calls one hidden
[benchmark entry point](../src/tui/bench.rs) instead of importing the row,
search and table models.

Hosts can supply `trova::config::HostDefaults` to `load_settings` for a
Prowlarr XML file and a media root containing `Movies` and `TV Shows`.
For automation, use the [CLI and JSON contracts](compatibility.md).

## From query to results

1. [config](../src/config.rs) resolves defaults, TOML, XML credentials
   and endpoint policy. Library workers receive only paths and their
   explicitness, not a copy of the API key.
   [results](../src/results.rs) resolves launch filters. An implicit sort
   follows protocol and browse mode; an explicit choice stays selected.
   Both interfaces pass the same `Filters` type to the exclusion pipeline.
   Fullscreen keeps draft text in the controls and remembers which choices
   were explicit separately from the values applied to cached results.
2. The CLI and TUI share [search](../src/search.rs) for target discovery
   and fanout, including in builds without `terminal`. Both streamed and
   collected answers retain typed provider failures in target order. Even
   when every indexer fails, the caller can inspect each cause before
   displaying a diagnostic. [Prowlarr](../src/client.rs) and TVmaze use a neutral
   [transport](../src/transport.rs) for request policy and body limits.
   Each worker reserves space before starting its request. Together, active
   requests and queued answers occupy at most 16 slots per search. The
   collector or TUI worker can receive them out of order. The merge places
   each batch in target order, not completion order. A failed indexer is
   not the same as a successful empty answer.
   Both interfaces use `SearchStatus` for failed indexers, skipped rows and
   the optional schedule. A disabled check or a lookup with no match isn't
   a failure. The CLI waits for requested checks before unattended selection;
   fullscreen rows can appear while a schedule is pending. A late answer
   updates only the matching search or its restorable snapshot.
3. [titles](../src/titles) interprets release names. The fullscreen
   [search worker](../src/tui/search.rs) prepares immutable evidence one
   answer at a time. `ListingFacts` stores raw evidence for ranking, filtering
   and grouping. Display spans are separate: when sanitization changes a
   title, only its display offsets need to be recalculated. A one-shot CLI
   listing skips this cache and computes evidence as each rule needs it.
   Two CPU slots are shared across searches. Cancellation
   stops waiting immediately; a thread already analyzing a batch checks
   between listings and holds its slot until it returns. Search generations
   keep stale answers out of a newer view. Pending analyzed batches use
   separate capacity so control messages need not wait on result delivery.
4. [Rows](../src/tui/rows.rs) apply the current filters, schedule and
   library information, sort and group the results. These decisions can
   change without another network request. The table fits sanitized text
   to the terminal; display offsets aren't offsets into raw indexer data.
   [Library presentation](../src/formatting/library.rs) fits episode
   progress to available cells. A fullscreen view caches the fitted text
   by library, schedule, date and width; scans carry no rendering state.
5. A displayed position is temporary. [Identity](../src/models/identity.rs)
   distinguishes a content match from a grab target. The
   [grab plan](../src/models/grab_plan.rs) keeps the first pick for each
   target. The [JSON listing](../src/json_listing.rs) projects only the
   documented fields, not the grab target. Fullscreen confirmation
   reviews a fixed selection, not whatever later occupies those positions.
   It checks the live generation's schedule even when the drawn table is
   behind. A pending airdate lookup blocks approval. A new answer or a
   changed library match resets the dialog to Cancel and requires a new
   draw and fresh input.
   A request with an unknown outcome isn't retried automatically.

## Which release is this?

Suppose a torrent titled `Example.S01E02` comes from indexer 7 with GUID
`a` and a single valid info hash H. H and J below stand for **different**
valid hashes. These are three separate questions:

- **Did I pick this listing?** The fullscreen [listing key](../src/tui/state.rs)
  includes protocol, indexer ID, GUID, exact title and content key. A new
  seeder count or row number doesn't change it. A mirror moving into row 1
  does not inherit the original pick.
- **Is it the same content?** Indexer 9, GUID `b`, can advertise H in a
  magnet instead. Equivalent hex and base32 hashes normalize to the same
  [content key](../src/models/identity.rs). These are mirrors, not the
  same listing or submission target. If valid hashes disagree, don't choose
  one: fall back to protocol, target, title and the set of claims. The same
  fallback applies without a hash, with an empty set.
- **Would the same request be sent?** A second listing at indexer 7, GUID
  `a`, claiming J instead of H has different content and a different listing
  key but the **same grab target** `(7, a)`. If both are confirmed in a batch,
  [planning](../src/models/grab_plan.rs) sends the first once and records the
  other as shared. Reversing pick order changes which one represents it.
  Without both ID and GUID a row can't be picked or sent. A unique torrent
  hash can still identify its content; without one there's no fallback key.

Arrival order must not change the merged order for a fixed discovery
sequence. That's different from reordering indexers or picks: provider
order can break ties, and pick order is deliberate. A folded group of
encodes is a display choice, not another way to establish identity.
The [merge tests](../src/search.rs) permute incoming answers, while the
[identity tests](../tests/domain/identity.rs) vary hash spellings, conflicting
claims, missing targets and the order of confirmed picks.

## Fullscreen state and redraws

The [results view](../src/tui/app/results.rs) owns the displayed rows, picks,
fold choices, cursor and scroll position. The search controller can be ahead
of that view while streamed replies wait for the next draw. A replacement
saves the view once, keyed to the completed search generation. Cancelling
or dismissing a failure reapplies its choices to the restored response,
including any late schedule, then locates the cursor by identity. Finishing
a grab clears its picks from both the current and saved views.

A filter or result change produces groups and counts in one pass. A width
change refits the table and surrounding text; a height change only needs
the viewport measured again. Neither resize reranks listings. The screen
derives warnings and draft prompts from the displayed response and controls,
separately from action feedback and expiring notices.

Up Next separates [schedule checks](../src/library/up_next/schedules.rs)
from the [ready-show search queue](../src/tui/up_next/queue.rs). Opening
the dialog can load cached schedules but does not start network checks.
Explicit checks reuse a dedicated TVmaze connection pool without Prowlarr
credentials. Cancellation interrupts a request or retry delay and still
allows completed lookups to be saved. The queue resolves each target at
launch and rechecks the active target after a grab. [Session submissions](../src/library/up_next.rs)
survive a rescan. A successful episode grab records concrete coordinates;
a pack waits for a matched schedule, then resolves once against the owned
frontier and the local date when its request was claimed.

A [grab batch](../src/tui/grabbing.rs) tracks each confirmed target from
queued to sending to success or failure. Unclaimed rows finish as not sent;
a worker interrupted while sending leaves an unknown outcome. Progress
messages update the dialog and status without rebuilding the result table.
A new successful checkmark invalidates that table. On exit the terminal
is restored before waiting for confirmed work and printing its report.

## Resource limits

Each JSON response is limited to 8 MiB both on the wire and after
decompression. Backpressure bounds the transfer queue, **not** the size of
a finished search. Display, sorting and deduplication still need the parsed
rows across all indexers. To reduce memory use, limit the indexers or lower
`--limit` (per indexer); `--show` only shortens the final listing.

A [network timeout](configuration.md#connect) cannot cancel a filesystem
syscall already running on a blocking thread. A scan cannot delay a
successful search past five seconds from scan start. A slower search can
still use a scan that has finished by then. Failed searches don't wait. Up Next allows two
seconds for a cache operation, serializing access even if a worker is still
blocked. A cache miss can mean another TVmaze request on explicit refresh.
The executable shuts down without joining abandoned blocking work.

## Terminal boundary

The executable uses GNU Readline for interactive CLI prompts. Its
[small native binding](../crates/readline-ffi/README.md) confines unsafe
code and runs each prompt in a child. Fullscreen input instead uses the
[TUI event loop](../src/tui/app/screen.rs). On Unix, the executable passes
two read-only signal queries from the same binding to the fullscreen
adapter. This reuses the process-level signal implementation without
giving the library a dependency on a line editor at runtime.

`cargo check --locked --no-default-features --lib` checks the library
without building the binding, CLI parser, Ratatui or fullscreen drivers.
Adding `--features terminal` enables the adapters without the native
line editor. Neither configuration builds a standalone executable.
The supported executable includes both interfaces and requires GNU
Readline even when started with `--tui`. See [terminal behavior](terminal.md)
for the job-control and paste contracts.

### Why keep GNU Readline?

The cost is a separate development package on Linux or Homebrew keg on
macOS, a compatible shared library at runtime **even for list-only use**,
and one short-lived child per interactive CLI prompt. The [build script](../crates/readline-ffi/build.rs)
checks headers; the child checks the loaded implementation. Moving a
binary alone may leave the dynamic loader without the right library.
Distribution also needs [corresponding source](release-readiness.md).
Library consumers can disable default features to avoid the native build.
To check the boundary, point `TROVA_READLINE_PREFIX` at an empty temporary
directory. Both library checks above (including `--features terminal`)
should still build, while `cargo check --locked --bin trova` must report the
missing header. Unset the override before installing. Check the resulting
binary with `otool -L` on macOS or `ldd` on Linux.

- macOS libedit would save a package there, but its compatibility interface
  lacks the GNU-specific hooks and version checks used for paste handling
  and redraw. It isn't a drop-in link change.
- A Rust editor such as rustyline could remove the system Readline install,
  but would need an adapter for edit cancellation, queued bytes, job
  control and restoration. The fullscreen signal queries would still need
  an implementation. A plain line read also loses editing and can't safely
  treat pasted newlines as confirmation.
- Bundling GNU Readline shifts installation to the build and distribution
  pipeline; it doesn't eliminate native code or update and license obligations.

Keep the isolated binding. No alternative has demonstrated equivalent
behavior here. Before switching, run the prompt and fullscreen PTY suites
on Linux and macOS plus the release CLI checks: a bracketed paste must
not submit, an interrupt or cancellation must not become consent, and stops,
disconnects and child failure must restore the terminal without handing a
partial paste to the shell. See the [binding design](../crates/readline-ffi/README.md)
for the exact signal and paste protocol.

## Local state

[Query history](../src/tui/history.rs) queues only new queries. The writer
locks a sibling file across the read, merge and atomic replacement; locking
the replaced file itself would not serialize writers opening the new file.
The [TVmaze cache](../src/airdates/cache.rs) is separate, disposable state.
Concurrent refreshes can overwrite one another's cached lookups, causing
a later refresh to repeat a request. See [privacy and storage](configuration.md).
