# Changelog

This log tracks user-facing changes from the public-source preparation
onward. The application version in the root Cargo manifest identifies
the build line. For unreleased builds, include the Git revision too.
A manifest version is not evidence of a published artifact.

Before 1.0, use a patch increment for fixes and compatible features, and
a minor increment for intentionally incompatible CLI, configuration or
JSON changes. From 1.0 onward, use a patch increment for fixes, a minor
increment for compatible features and a major increment for breaking
changes. Document migrations here before release. Terminal layout and
Rust library internals are not stable automation interfaces.

## Unreleased

- Homebrew is now the recommended way to install trova on macOS and Linux.
  Run `brew install colinperel/tap/trova`. Cargo installation remains supported.
- CLI prompts now exit without accepting an answer if a separate display
  disconnects. An open bracketed paste still waits for its end marker or
  input loss.

## 0.3.2 — 2026-12-22

Source-only release. [Build and install from source](README.md#install-from-source).

- [Try the local demo](README.md#try-it-without-prowlarr) without a server
  or credentials. First-run messages explain setup and connectivity checks.
  Empty fullscreen results distinguish an empty reply from local filtering.
- Grab review keeps the selected targets, waits for pending airdate checks
  and updates warnings when a schedule or library scan arrives. Wait for the
  choices before pressing `y`: queued input can't confirm. Clearing hidden
  picks works even when all results are filtered out.
- Fullscreen respects explicit sort and kind choices even when they match
  the current automatic value. Grab progress no longer rebuilds the table
  on each request.
- Up Next remembers successful submissions across searches and library
  rescans in the same session. A pack doesn't cover episodes that air
  after the day it was submitted.
- Title matching distinguishes audio layouts from season ranges, recognizes
  loose episode numbers separated by underscores and avoids counting TV
  releases as owned movies. Language detection recognizes unpadded episode
  markers. These corrections can change which rows pass filters, so check
  listings before using unattended grabs.
- On Unix, fullscreen restores the terminal and finishes confirmed grabs
  before exiting on SIGTERM or SIGHUP. CLI prompts now request bracketed
  paste even with an empty `FORCE_COLOR` on compatible terminals.

No CLI flag, configuration, JSON schema or exit-code migration is required.

## 0.3.1 — 2026-12-20

Source-only release. [Build and install from source](README.md#install-from-source).

- Fullscreen: cycle `s` to Season for numeric season ordering and `z` to
  compare packs. Counts include the shown release; Space picks just that
  listing. Default sorting, CLI output and grab targets are unchanged.

## 0.3.0 — 2026-12-20

Source-only release. [Build and install from source](README.md#install-from-source).

### Breaking change and migration from 0.2.0

Fullscreen search history and TVmaze lookups are now opt-in. Omitted
`history` and `airdates` settings default to `false` instead of `true`.
New starter files set both to `false`. Explicit settings still apply,
including `true` values in a 0.2.0 starter file. Upgrading does not rewrite
your configuration or delete saved history or cached schedules.

**Before running unattended TV grabs**, check `airdates`. When it is off,
trova skips unaired-episode checks and disables Up Next. An unattended
grab can select a previously hidden unaired release.

To keep either former default, set the corresponding key at the top level
of `$XDG_CONFIG_HOME/trova/config.toml` (normally `~/.config/trova/config.toml`),
before any table headers:

```toml
history = true   # Save fullscreen queries across sessions.
airdates = true  # Send show names to TVmaze for episode checks and Up Next.
```

### Other changes

- JSON and human listings still reach stdout if stderr cannot receive a
  warning. Commands that can prompt for or submit a grab still stop.
- Fullscreen search warnings stay with the displayed results, including
  after cancelling or dismissing a failed replacement search.
- Resizing fullscreen results no longer reranks listings or switches
  between mirrors of the same release.
- If a fullscreen grab worker stops mid-request, the report now marks
  that outcome as unknown, not unsent. Check Prowlarr history before retrying.
- Search each enabled indexer ID once. Conflicting names or enabled states
  exclude that ID and make the search incomplete.

## 0.2.0 — 2026-12-20

Renamed the project from `find-torrent` to `trova`.

### Breaking changes and migration from 0.1.0

- **Package, binary, and library crate:** Renamed from `find-torrent`
  (`find_torrent`) to `trova`. Update shell aliases, scripts, and any
  library imports.
- **Configuration and state paths:** Moved from
  `$XDG_CONFIG_HOME/find-torrent/` (`~/.config/find-torrent/`) and
  `$XDG_STATE_HOME/find-torrent/` (`~/.local/state/find-torrent/`) to
  `$XDG_CONFIG_HOME/trova/` and `$XDG_STATE_HOME/trova/`. To keep
  existing settings, history, and schedule cache, move those directories
  before running `trova` (for example,
  `mv ~/.config/find-torrent ~/.config/trova` and
  `mv ~/.local/state/find-torrent ~/.local/state/trova`).
- **Environment variables:** Renamed `FIND_TORRENT_*` variables to
  `TROVA_*` with no legacy fallback: `TROVA_MOVIES_DIR`, `TROVA_TV_DIR`,
  `TROVA_TVMAZE_URL`, `TROVA_READLINE_PREFIX`, `TROVA_BIN`, and
  `TROVA_TUI_PTY_BIN`. `PROWLARR_*` environment variables are unchanged.
- **Repository and metadata:** Repository moved to
  `https://github.com/colinperel/trova`, HTTP `User-Agent` changed to
  `trova/<version>`, and GNU Readline application metadata updated to
  `trova`.

### Visual updates

- Replaced the TUI splash emblem and README lockup with the `trova`
  viewfinder mark and wordmark, and refreshed README screenshots.

## 0.1.0 — 2026-12-19

First public source-only release.

### Differences from earlier private builds

- **Breaking:** `--yes` refuses to grab from incomplete results by default.
  Handle exit 1 without assuming a request was sent. After upgrading the
  executable, opt into the former best-effort policy only if appropriate
  with `--allow-incomplete`. Remove that flag before rolling back; older
  executables can grab from partial results without it. No JSON fields or
  stored state formats changed.
- `--all-languages` and `--hide-suspect` let you reverse the corresponding
  audio and suspect filters for one run without editing TOML.
- Malformed selections and noninteractive grabs lacking `--yes` now fail
  before configuration or network access. A valid position outside the
  displayed range still depends on the search.
- TOML and XML inputs must be regular files no larger than 4 MiB.
  Replace pipes with private files before upgrading.

### Other changes

- Replaced unmaintained Chrono ([RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html))
  with `time` and `httpdate`. No cache migration is needed.
- Create private starter settings with `--init-config` and diagnose
  connectivity, authentication and indexer availability with `--doctor`.
- Configure audio, resolution, codec and size preferences under
  [ranking](docs/configuration.md#ranking).
- Report failed schedule checks instead of silently omitting them.
  Bound the CLI wait for library annotations and keep schedule cache I/O
  off the fullscreen event loop. Limit queued search results and stop
  trickling JSON responses after [a total transfer budget](docs/configuration.md#connect).
- Make terminal dependencies optional for library-only builds and narrow
  the unversioned Rust implementation interface. Library scans take
  `&settings.library_roots()`, not the full credential-bearing settings.
- Show recent searches when history is enabled and offer Up Next only
  when the TV library is ready. Use Ctrl+G to leave the query over SSH.
- Show shortcuts beside active filters, distinguish local title filtering
  from indexer searches and group footer actions by task. Show what
  `d` will review before confirmation.
- Align grouped releases, limit the title column on wide screens and
  list exclusion counts largest first. Keep the visible row range in the header.
- Keep the cursor visible when scrolling with the mouse wheel. Details
  and keyboard actions follow the cursor to the nearest visible row.
- Restore picks and the previous view when a replacement search is
  cancelled or its error dismissed.
- Analyze incoming results off the fullscreen event loop so large replies
  no longer hold up input while their titles are parsed.
- Require a displayed grab confirmation and warn about repeated or
  uncertain submissions in the same session.
- Merge concurrent query history updates and warn on exit if pending
  writes could not be confirmed.
- Use typed episode status for Up Next so display wording no longer
  determines how shows are grouped.
- Document GPL-3.0-or-later licensing for both workspace crates, GNU
  Readline requirements, adapted Rich/Textual/CPython/Expat third-party
  notices and the Rust 1.99 minimum.
- Align `--init-config` starter comments with built-in defaults, omit the
  `l` owned-releases hint when no library hides rows, and use singular
  wording for single-item exclusion and empty-state counts.
