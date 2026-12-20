![find-torrent](docs/assets/logo/lockup.svg)

# find-torrent

A standalone Rust terminal client for searching Prowlarr and selecting releases to grab. Original project code is licensed under [GPL-3.0-or-later](LICENSE); see [third-party notices](third_party/README.md).

## Install from source

Use stable Rust 1.99 or newer and GNU Readline 8.1–8.x. On Debian or
Ubuntu install `libreadline-dev`; on macOS install Homebrew's `readline`.
From this checkout, install into Cargo's bin directory (usually `~/.cargo/bin`):

```sh
cargo install --path . --locked
```

Follow [first-time setup](docs/setup.md) to configure Prowlarr and check
connectivity with `find-torrent --doctor`. Already configured? Skip setup
and try a [list-only search](#cli).

The binary links GNU Readline dynamically and runs a child process per
prompt. macOS's built-in libedit is not supported.
`FIND_TORRENT_READLINE_PREFIX` points the build at another installation. Readline is GPL-3.0-or-later; a binary linking it must not be given to others except under those terms. Programs using the library never link Readline; `default-features = false` also stops them building it. See `crates/readline-ffi/README.md`, which holds the workspace's only `unsafe` code.

By default, fullscreen searches are saved locally and TV searches can send
show names to TVmaze. Set `history = false` and `airdates = false` to disable
these features. Disabling air dates also disables unaired-episode checks.
See [configuration and privacy](docs/configuration.md) before searching.

## CLI

```sh
find-torrent "Big Buck Bunny" --list-only        # list, never grab
find-torrent --browse -c movies --show 5 --json  # ranked results on stdout
find-torrent "Big Buck Bunny" --grab 1           # review this run's first row
```

On a terminal, a plain search offers a selection prompt; press Enter to
leave without grabbing. Without a terminal it only lists. Unattended grabs
require both an explicit selection (`--grab` or `--grab-top`) and `--yes`.
The row limit (`--show`) applies after filters and mirror selection;
`--limit` instead sets the number requested from each indexer.
Warnings go to stderr, including with `--json`. [JSON output](docs/compatibility.md#json-output)
includes suspect rows with a reason even when the human listing hides them.
For example, disk images such as `.iso` are flagged as archives. Use
`--include-suspect` to inspect these in a human listing.

Each indexer search discards rows that name a different indexer ID. Rows
without an ID can still be listed but cannot be grabbed. Partial listings
remain available with warnings. **Unattended grabs stop before submission**
if an indexer fails, discovery or search skips malformed rows, or a relevant
TVmaze lookup fails. This matters because a missing result can change which
release occupies row 1. Only add `--allow-incomplete` to an explicit
`--grab … --yes` or `--grab-top --yes` if you accept that risk. Positions
are specific to this run, not a previous listing or JSON response.

Exit 0 means a successful listing or batch, 1 means no results, an
operational error, cancellation of a requested grab, or an incomplete batch,
and 2 means invalid arguments or settings. A closed listing pipe is normal;
if you requested a grab, a broken pipe exits 141 rather than claiming success.
Run `find-torrent --help` for all switches.

## Fullscreen interface

```sh
find-torrent --tui                         # open splash & query prompt
find-torrent --tui "dune"                  # search immediately
find-torrent --tui --browse -c movies      # browse a named category
```

![Results sorted by quality with row 2 picked and the cursor on row 3](docs/images/results.png)

This example uses synthetic releases. The pick stays on row 2 when the
cursor moves to row 3. Press `d` to review the picked release.

**Reading the results.** Press `/` for a new indexer search or `Ctrl+F`
to narrow the current results by title without another request. The filter
line pairs shortcuts with the values in effect. A count like `f +2` means
two values didn't fit; press `f` to open the panel. Exclusions are listed
largest first. “253 of 589 shown” with 44 folded and 292 excluded means
297 releases made it into the table. A badge like `▸7` counts all seven
versions, including the one shown. Press `z` to compare them or `Enter`
to read a full release name.

**Title and year.** Indexers can return loose matches. For a search like
`From (2022)`, automatic quality sorting in the TUI favors releases
starting with the same title and year. Put the year in parentheses or
square brackets; plain numbers can be part of a title. This applies
within each audio preference tier. Other matches remain eligible.
A missing year or a leading release group can prevent a match. To use
quality alone, choose it explicitly. Browse, exact Up Next episode
searches and CLI ranking (including `--grab-top`) are unchanged.

**Up Next.** Unchecked shows have their own section. Open Other to see
checked shows that are caught up, have ended or need attention. Use
`Space` on either heading to expand or collapse it. A READY row shows
the next episodes and any older gaps; `i` shows the dates.

Quick keys:
- **Search & browse**: `/` focus query, `b` browse by category, `↓` pick category or indexer in the filter panel, `Ctrl+R` query history, `Ctrl+N` Up Next (cached TVmaze air dates; `Shift+R` refreshes).
- **Filter & sort**: `Ctrl+F` filter titles, `f` toggle filter panel (`SEARCH` re-runs on `Enter`; `REFINE` updates live; `Space` toggles checkboxes), `p` protocol, `s` sort, `l` hide/show owned releases, `e` English-only, `v` resolution, `0` reset.
- **Pick & grab**: `j`/`k` navigate, `z` expand/collapse versions, `Enter` release details, `Space` pick, `a`/`A` pick all / clear picks, `d` review picks (or the cursor row if nothing is picked), `y` confirm, `n` cancel, `D` grab log, `?` help, `q` quit.

The startup screen focuses the query. Type to search, or press Ctrl+G
then `b` to browse. Ctrl+G or Esc backs out one level: it closes a dialog,
leaves a field, or cancels a search. On
Unix the interface requests explicit Esc reporting (kitty keyboard flag 1)
without sending a capability query. It pops that flag before handing the
terminal back. On a legacy terminal, a bare Esc remains pending: the next
byte may complete an Alt chord or begin a paste marker. Use Ctrl+G for an
immediate Back on either kind of terminal. Ctrl+C and Ctrl+Q request quit;
Ctrl+Z is not a fullscreen key binding. When a search lands or fails, or
the startup check fails, a field your last key or paste left you in
(typing, recalling history, or moving there) keeps focus, so typing there
stays text; otherwise focus moves to the results.

Cancelling a replacement search or dismissing its error restores your
previous picks, expanded groups, cursor, table position and open details.
Picks made only in the cancelled search are discarded. If a filter hides a
pick, change the filter or clear picks with `A` before grabbing.

![Review of the picked release with Cancel selected](docs/images/review.png)

**Review before sending.** Press `d` and wait for the question and choices.
Only then does lowercase `y` or Enter on the confirm button submit. Cancel
is the default. Typing `dy` together before the screen updates doesn't
submit. The review flags successful or uncertain submissions from this
session, including mirrors identified by the same content hash. It still
allows an intentional repeat. Check Prowlarr history first if delivery
was uncertain.

See [terminal behavior and troubleshooting](docs/terminal.md) for SSH,
mouse controls, job control, paste handling and disconnects.

## CLI verification

Install `just` to run the local gates. `just build` produces
`target/release/find-torrent`. `just check` runs formatting, Clippy,
workspace tests (including terminal and PTY tests) and the library-only check. `just verify` adds
the release CLI suite. CI also runs the library tests without terminal
features, tests a fresh install on Linux and macOS and audits the lockfile.
`just bench` times synthetic batches separately: title analysis, merge and
snapshot, row derivation, refinement, sorting, restoration and settled table
preparation at 80, 100 and 160 columns. Compare repeated runs on the same
idle machine. These CPU timings exclude scheduling, library and network I/O,
and terminal paint.
See the [distribution checklist](docs/release-readiness.md) and [candidate build instructions](docs/binaries.md) before sharing builds.

`just cli` builds the debug binary and runs the black-box suite.
`just cli-release` runs the same suite on the release binary. Both use
loopback fixtures and temporary configuration, not your Prowlarr settings.
These gates need Bash, Python 3, curl, and a populated Cargo cache; the
harness checks the binary against this checkout with Cargo offline. For a
separate `--target-dir`, set `FIND_TORRENT_BIN` to the built executable using
the same absolute target-directory spelling passed to Cargo (for example,
`/tmp` rather than `/private/tmp` on macOS).

Rust is the supported client. Its tests and CLI checks define the behavior;
the old Python client is not needed to build, run, or verify it. Python 3
above runs the test fixtures, not the old client.

For an optional historical comparison of release JSON and requests, use a
read-only checkout of the Python client at `45a2ec8` with its development
environment installed:

```sh
just parity /path/to/find-torrent
```

## Configuration and requests

See [configuration and privacy](docs/configuration.md) for credential
precedence, remote access and optional lookups. Neither service follows
redirects or uses ambient proxies. A grab whose delivery is uncertain is
not replayed: check Prowlarr history before attempting it again.

The credential loader pins `expat` 0.1.0-beta.2, a pure Rust port, for
namespace-aware validation and to refuse external identifiers and internal
subsets before processing them. A bare `DOCTYPE` is allowed. The parser
requires a `1.` followed by digits in an explicit version declaration.
Like the Python reference, it uses Expat's XML 1.0 Fourth Edition name
rules and namespace separator.
Host applications can pass `find_torrent::config::HostDefaults` to
`load_settings` to provide an optional Prowlarr XML path and a media root
containing `Movies` and `TV Shows`. No Python adapter is needed.

## Project resources

- [Architecture](docs/architecture.md)
- [Compatibility and Python differences](docs/compatibility.md)
- [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md)
- [Report a vulnerability privately](SECURITY.md)
