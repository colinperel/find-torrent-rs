# Architecture

Start at [main.rs](../src/main.rs). The executable selects a terminal
adapter; [cli](../src/cli) parses the request, resolves settings and
dispatches the command. The command-line and fullscreen paths share the
same Prowlarr client and domain rules.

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
   A request with an unknown outcome isn't retried automatically.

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
launch and rechecks the active target after a grab.

A [grab batch](../src/tui/grabbing.rs) tracks each confirmed target from
queued to sending to success or failure. Unclaimed rows finish as not sent;
a worker interrupted while sending leaves an unknown outcome. On exit the
terminal is restored before waiting for confirmed work and printing its
report.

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
The optional `terminal` feature enables the adapters without the native
line editor. Neither configuration builds a standalone executable.
The supported executable includes both interfaces and requires GNU
Readline even when started with `--tui`. See [terminal behavior](terminal.md)
for the job-control and paste contracts.

## Local state

[Query history](../src/tui/history.rs) queues only new queries. The writer
locks a sibling file across the read, merge and atomic replacement; locking
the replaced file itself would not serialize writers opening the new file.
The [TVmaze cache](../src/airdates/cache.rs) is separate, disposable state.
Concurrent refreshes can overwrite one another's cached lookups, causing
a later refresh to repeat a request. See [privacy and storage](configuration.md).
