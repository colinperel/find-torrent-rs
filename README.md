![find-torrent](docs/assets/logo/lockup.svg)

# find-torrent

A fast Rust CLI and fullscreen terminal interface for searching
[Prowlarr](https://prowlarr.com/), ranking releases locally, and sending
selected grabs to Prowlarr's download client.

`find-torrent` is a client for your own Prowlarr instance (a separate
self-hosted indexer manager). It does not connect to trackers directly or
download media itself: listing and filtering need only Prowlarr with at least
one enabled indexer, and grabbing hands only the releases you explicitly
confirm to a download client configured in Prowlarr.

![Results sorted by quality with row 2 picked and the cursor on row 3](docs/images/results.png)

*Synthetic example releases. Picking row 2 keeps the selection while moving the
cursor to row 3; pressing `d` opens a review dialog before anything is sent.*

## Key features

- **CLI and fullscreen TUI:** Scriptable plain-text or `--json` listings,
  interactive prompts, and a keyboard-driven fullscreen table (`--tui`).
- **Local quality ranking and version folding:** Parses resolution, source,
  HDR, codec, audio, language, and season/episode from release titles,
  evaluates release size locally, and folds alternate encodes of the same
  release behind expandable badges (`▸7`).
- **Configurable ranking and filters:** Configure `[ranking]` preferences in
  TOML, and customize protocol, seeder floor, max size, resolution, audio
  language, and sort order in TOML or per command.
- **Optional library and Up Next awareness:** Optionally scan local `Movies`
  and `TV Shows` directories to hide owned releases and check running shows for
  missing aired episodes via TVmaze.
- **Explicit safety guardrails:** Cancel-by-default grab review, refusal of
  unattended `--yes` grabs on incomplete searches unless `--allow-incomplete`
  is passed, credential scrubbing, link vetting, and no ambient proxies or
  redirects.

## Quick start

1. Install prerequisites (stable Rust 1.99+ and GNU Readline 8.1–8.x; see
   [Install from source](#install-from-source)) and build from this checkout:

   ```sh
   cargo install --path . --locked
   ```

2. Create a private starter config file (or supply `PROWLARR_API_KEY` /
   `PROWLARR_CONFIG_XML`), add your Prowlarr API key, and review the privacy
   toggles:

   ```sh
   find-torrent --init-config
   ```

3. Verify connectivity and enabled indexers without searching or grabbing:

   ```sh
   find-torrent --doctor
   ```

4. Run a safe list-only search or open the fullscreen interface:

   ```sh
   find-torrent "Big Buck Bunny" --list-only
   find-torrent --tui
   ```

Follow [first-time setup](docs/setup.md) for Prowlarr API key setup, remote
connections, and troubleshooting.

## Install from source

**Supported platforms:** Linux and macOS. Windows is not supported for the
interactive CLI or fullscreen TUI.

**Prerequisites:**

- Stable Rust **1.99** or newer (`cargo` and `rustc`)
- **GNU Readline 8.1–8.x** development headers and shared library:
  - Debian / Ubuntu: `sudo apt-get install libreadline-dev`
  - macOS (Homebrew): `brew install readline`

From this checkout, install into Cargo's bin directory (usually `~/.cargo/bin`):

```sh
cargo install --path . --locked
```

The binary links GNU Readline dynamically and runs a short-lived child process
per CLI prompt. macOS's built-in `libedit` is rejected at both build time and
runtime. Set `FIND_TORRENT_READLINE_PREFIX` to point the build at a custom
Readline installation. Programs depending only on the Rust library never link
Readline; setting `default-features = false` also avoids building
`crates/readline-ffi`, which holds the workspace's only `unsafe` code (see
[crates/readline-ffi/README.md](crates/readline-ffi/README.md)).

## Privacy and limitations

- **Default privacy behavior:** By default, `history = true` stores up to 200
  recent fullscreen searches under `$XDG_STATE_HOME/find-torrent/history`, and
  `airdates = true` can send TV show names to TVmaze for unaired-episode checks
  and Up Next. Set `history = false` and `airdates = false` in `config.toml`
  before searching to opt out (disabling air dates also disables unaired checks
  and Up Next). See [configuration and privacy](docs/configuration.md).
- **Network boundaries:** Neither Prowlarr nor TVmaze requests follow HTTP
  redirects or use ambient proxy environment variables. Non-loopback
  `PROWLARR_URL` endpoints require `PROWLARR_ALLOW_REMOTE=1` (and HTTPS unless
  `PROWLARR_ALLOW_INSECURE_HTTP=1` is also set).
- **External service requirements:** Requires a running Prowlarr instance with
  at least one enabled indexer. Grabbing also requires an enabled download
  client in Prowlarr. A media library is optional.
- **No automatic grab replay:** A grab whose delivery is uncertain is never
  retried automatically; check Prowlarr history before retrying. Result
  positions apply only to the current run.
- **Terminal caveats:** Fullscreen and interactive prompts require a real
  terminal. Interactive CLI prompts request bracketed paste on escape-capable
  terminals, but on terminals without escape support (`TERM=dumb` or
  `TTY_COMPATIBLE=0`) — or any terminal that does not honor bracketed paste —
  unmarked multiline pastes are indistinguishable from typing and can confirm
  a grab. See [terminal behavior](docs/terminal.md).

## CLI

```sh
find-torrent "Big Buck Bunny" --list-only        # list, never grab
find-torrent --browse -c movies --show 5 --json  # ranked results on stdout
find-torrent "Big Buck Bunny" --grab 1           # review this run's first row
```

On a terminal, a plain search offers a selection prompt; press Enter to leave
without grabbing. Without a terminal it only lists. Unattended grabs require
both an explicit selection (`--grab` or `--grab-top`) and `--yes`. The row
limit (`--show`) applies after filters and mirror selection; `--limit` instead
sets the number requested from each indexer. Warnings go to stderr, including
with `--json`. [JSON output](docs/compatibility.md#json-output) includes
suspect rows with a reason even when the human listing hides them. For example,
disk images such as `.iso` are flagged as archives; use `--include-suspect` to
inspect them in a human listing.

Each indexer search discards rows that name a different indexer ID. Rows
without an ID can still be listed but cannot be grabbed. Partial listings
remain available with warnings. **Unattended grabs stop before submission** if
an indexer fails, discovery or search skips malformed rows, or a relevant
TVmaze lookup fails. This matters because a missing result can change which
release occupies row 1. Only add `--allow-incomplete` to an explicit
`--grab … --yes` or `--grab-top --yes` if you accept that risk. Positions are
specific to this run, not a previous listing or JSON response.

Exit codes:

- `0` — successful listing or all requested grabs succeeded (a closed listing
  pipe also exits `0`)
- `1` — no results, operational error, cancelled grab, or failed/incomplete
  batch
- `2` — invalid arguments or configuration error
- `130` — interrupted (`Ctrl+C`)
- `141` — broken output pipe during a requested grab

Run `find-torrent --help` for all switches.

## Fullscreen interface

```sh
find-torrent --tui                              # open splash & query prompt
find-torrent --tui "Big Buck Bunny"             # search immediately
find-torrent --tui --browse -c movies           # browse a named category
```

**Reading the results.** Press `/` for a new indexer search or `Ctrl+F` to
narrow the current results by title without another request. The filter line
pairs shortcuts with the values in effect. A count like `f +2` means two values
didn't fit; press `f` to open the panel. Exclusions are listed largest first.
“253 of 589 shown” with 44 folded and 292 excluded means 297 releases made it
into the table. A badge like `▸7` counts all seven versions, including the one
shown. Press `z` to compare them or `Enter` to read a full release name.

**Title and year.** Indexers can return loose matches. For a search like
`From (2022)`, automatic quality sorting in the TUI favors releases starting
with the same title and year. Put the year in parentheses or square brackets;
plain numbers can be part of a title. This applies within each audio preference
tier. Other matches remain eligible. A missing year or a leading release group
can prevent a match. To use quality alone, choose it explicitly. Browse, exact
Up Next episode searches and CLI ranking (including `--grab-top`) are
unchanged.

**Up Next.** Requires both a configured TV library (`[library].tv_dir` or
`FIND_TORRENT_TV_DIR`) and `airdates = true`. Unchecked shows have their own
section. Open Other to see checked shows that are caught up, have ended or need
attention. Use `Space` on either heading to expand or collapse it. A READY row
shows the next episodes and any older gaps; `i` shows the dates.

Quick keys:

- **Search & browse:** `/` focus query, `b` browse by category, `↓` pick
  category or indexer in the filter panel, `Ctrl+R` query history, `Ctrl+N` Up
  Next (requires TV library and `airdates = true`; `r` checks remaining shows,
  `Shift+R` refreshes all), `r` retry or repeat request.
- **Filter & sort:** `Ctrl+F` filter titles, `f` toggle filter panel (`SEARCH`
  re-runs on `Enter`; `REFINE` updates live; `Space` toggles checkboxes), `p`
  protocol, `s` sort, `l` hide/show owned releases, `L` rescan libraries, `x`
  hide/show suspect releases, `e` English-only, `t` all seasons / query season,
  `m` kind (all / packs / episodes), `v` resolution, `0` reset.
- **Pick & grab:** `j`/`k` navigate, `z` expand/collapse versions, `Enter`
  release details, `c` copy link, `o` open page (SSH: copy), `Space` pick,
  `a`/`A` pick all / clear picks, `d` review picks (or the cursor row if
  nothing is picked), `y` confirm, `n` cancel, `D` grab log, `?` help, `q`
  quit.

The startup screen focuses the query. Type to search, or press `Ctrl+G` then
`b` to browse. `Ctrl+G` or `Esc` backs out one level: it closes a dialog,
leaves a field, or cancels a search. On Unix the interface requests explicit
Esc reporting (kitty keyboard flag 1) without sending a capability query, and
pops that flag before handing the terminal back. On a legacy terminal, a bare
Esc remains pending because the next byte may complete an Alt chord or begin a
paste marker; use `Ctrl+G` for an immediate Back on either kind of terminal.
`Ctrl+C` and `Ctrl+Q` request quit; `Ctrl+Z` is not a fullscreen key binding.
When a search lands or fails, or the startup check fails, a field your last key
or paste left you in keeps focus so typing stays text; otherwise focus moves to
the results.

Cancelling a replacement search or dismissing its error restores your previous
picks, expanded groups, cursor, table position and open details. Picks made
only in the cancelled search are discarded. If a filter hides a pick, change
the filter or clear picks with `A` before grabbing.

![Review of the picked release with Cancel selected](docs/images/review.png)

**Review before sending.** Press `d` and wait for the question and choices.
Only then does lowercase `y` or Enter on the confirm button submit. Cancel is
the default. Typing `dy` together before the screen updates doesn't submit. The
review flags successful or uncertain submissions from this session, including
mirrors identified by the same content hash. It still allows an intentional
repeat. Check Prowlarr history first if delivery was uncertain.

See [terminal behavior and troubleshooting](docs/terminal.md) for SSH, mouse
controls, job control, paste handling and disconnects.

## Development and verification

Install `just` to run the local gates:

- `just build` produces `target/release/find-torrent`.
- `just check` runs formatting, Clippy, workspace tests (including terminal and
  PTY tests) and the library-only check (`--no-default-features --lib`).
- `just verify` adds the release CLI black-box suite (`tests/cli_blackbox.sh`).
- `just bench` times synthetic batches separately (title analysis, merge and
  snapshot, row derivation, refinement, sorting, restoration and settled table
  preparation at 80, 100 and 160 columns). Compare repeated runs on the same
  idle machine; these CPU timings exclude scheduling, library and network I/O,
  and terminal paint.

CI additionally checks the minimum supported Rust version (1.99), runs library
tests without default features (`cargo test --locked --no-default-features`),
exercises a clean source install on Linux and macOS (including PTY tests), and
audits `Cargo.lock` with `cargo audit -D yanked -D unsound`.

`just cli` builds the debug binary and runs the black-box suite; `just
cli-release` runs the same suite on the release binary. Both use loopback
fixtures and temporary configuration, never your Prowlarr settings. They need
Bash, Python 3, curl, and a populated Cargo cache (Cargo runs offline inside
the harness). For a separate `--target-dir`, set `FIND_TORRENT_BIN` to the
built executable using the same absolute target-directory spelling passed to
Cargo (for example, `/tmp` rather than `/private/tmp` on macOS).

Rust is the supported client; Python 3 above runs only the test fixtures. For
an optional historical comparison of release JSON and requests against a
read-only checkout of the earlier Python client at `45a2ec8`:

```sh
just parity /path/to/find-torrent
```

### Configuration and library embedding details

The credential loader pins `expat` 0.1.0-beta.2, a pure Rust port, for
namespace-aware validation and to refuse external identifiers and internal
subsets before processing them. A bare `DOCTYPE` is allowed, and an explicit
version declaration must begin with `1.` followed by digits. Host Rust
applications can pass `find_torrent::config::HostDefaults` to `load_settings`
to provide an optional Prowlarr XML path and a media root containing `Movies`
and `TV Shows`.

## License

Original project code across both workspace crates is licensed under
[GPL-3.0-or-later](LICENSE). Adapted third-party code, data tables and notices
are documented in [third_party/README.md](third_party/README.md). GNU Readline
is also licensed under GPL-3.0-or-later; linked binaries carry corresponding
source and notice obligations. See the
[distribution checklist](docs/release-readiness.md) and
[native candidate instructions](docs/binaries.md) before sharing binaries.

## Project resources

- [First-time setup](docs/setup.md) · [Configuration and privacy](docs/configuration.md) · [Terminal behavior](docs/terminal.md)
- [Architecture](docs/architecture.md) · [Compatibility and JSON output](docs/compatibility.md)
- [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Distribution checklist](docs/release-readiness.md)
- [Report a vulnerability privately](SECURITY.md)
