# Architecture

Start at [main.rs](../src/main.rs). The executable selects a terminal
adapter; [cli](../src/cli) parses the request, resolves settings and
dispatches the command. The command-line and fullscreen paths share the
same Prowlarr client and domain rules.

## From query to results

1. [config](../src/config.rs) loads settings.
   [results](../src/results.rs) resolves launch filters. An implicit sort
   follows protocol and browse mode; an explicit choice stays selected.
2. [client](../src/client.rs) fans out to indexers with bounded network
   concurrency. Answers may finish out of order. The merge places each
   batch in target order, not completion order. A failed indexer is not
   the same as a successful empty answer.
3. [titles](../src/titles) interprets release names. The fullscreen
   [search worker](../src/tui/search.rs) prepares immutable evidence one
   answer at a time. Two CPU slots are shared across searches. Cancellation
   stops waiting immediately; a thread already analyzing a batch checks
   between listings and holds its slot until it returns. Search generations
   keep stale answers out of a newer view.
4. [Rows](../src/tui/rows.rs) apply the current filters, schedule and
   library information, sort and group the results. These decisions can
   change without another network request. The table fits sanitized text
   to the terminal; display offsets aren't offsets into raw indexer data.
5. A displayed position is temporary. [Models](../src/models.rs) distinguish
   a listing, a content match and a grab target. Fullscreen confirmation
   reviews a fixed selection, not whatever later occupies those positions.
   A request with an unknown outcome isn't retried automatically.

## Terminal boundary

The executable uses GNU Readline for interactive CLI prompts. Its
[small native binding](../crates/readline-ffi/README.md) confines unsafe
code and runs each prompt in a child. Fullscreen input instead uses the
[TUI event loop](../src/tui/app/screen.rs). On Unix, the executable passes
two read-only signal queries from the same binding to the fullscreen
adapter. This reuses the process-level signal implementation without
giving the library a dependency on a line editor at runtime.

`cargo check --locked --no-default-features --lib` checks the library
without building the binding. It does not build a standalone executable.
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
