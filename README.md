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

See [configuration and privacy](docs/configuration.md) for a TOML example, library layout, and how to disable history or external lookups.

## CLI

```sh
find-torrent ubuntu server --list-only            # list, never grab
find-torrent --browse -c movies --show 5 --json  # ranked results on stdout
find-torrent debian --grab 1,3-4                 # review these displayed rows
```

On a terminal, a plain search offers a selection prompt; press Enter to
leave without grabbing. Without a terminal it only lists. Unattended grabs
require both an explicit selection (`--grab` or `--grab-top`) and `--yes`.
The row limit (`--show`) applies after filters and mirror selection;
`--limit` instead sets the number requested from each indexer.
Warnings go to stderr, including with `--json`. JSON preserves the reference's
field order, starting with `position` and `title`, and includes suspect rows
with a reason even when the human listing hides them.

Each indexer search discards rows that name a different indexer ID. Rows
without an ID can still be listed but cannot be grabbed. If some indexers
fail, the CLI warns and uses the remaining results, including for unattended
grabs. Positional selections refer to that run's displayed rows.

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

Quick keys:
- **Search & browse**: `/` focus query, `b` browse by category, `↓` pick category or indexer in the filter panel, `Ctrl+R` query history, `Ctrl+N` Up Next (cached TVmaze air dates; `Shift+R` refreshes).
- **Filter & sort**: `f` toggle filter panel (`SEARCH` re-runs on `Enter`; `REFINE` updates live; `Space` toggles checkboxes), `p` protocol, `s` sort, `l` hide/show owned releases, `e` English-only, `v` resolution, `0` reset.
- **Pick & grab**: `j`/`k` navigate, `z` expand/collapse encodes, `Enter` release details, `Space` pick, `a`/`A` pick all / clear picks, `d` grab, `D` grab log, `?` help, `q` quit.

`find-torrent --tui` opens the fullscreen interface. Esc or Ctrl+G backs
out one level: it closes a dialog, leaves a field, or cancels a search. On
Unix the interface requests explicit Esc reporting (kitty keyboard flag 1)
without sending a capability query. It pops that flag before handing the
terminal back. On a legacy terminal, a bare Esc remains pending: the next
byte may complete an Alt chord or begin a paste marker. Use Ctrl+G for an
immediate Back on either kind of terminal. Ctrl+C and Ctrl+Q request quit;
Ctrl+Z is not a fullscreen key binding. When a search lands or fails, or
the startup check fails, a field your last key or paste left you in
(typing, recalling history, or moving there) keeps focus, so typing there
stays text; otherwise focus moves to the results.

The results table has no visible scrollbar: its last column is blank
padding, so Age stays in place whether or not the rows overflow. The
wheel over the table scrolls it two rows a notch without moving the
cursor. Moving the cursor brings it back into view, while a move the
cursor cannot make (Up on the first row, End or a pick on the last)
leaves the view where it is. PageUp and PageDown scroll the view a page
and then move the cursor as far, so the cursor keeps its place on
screen; a half page only brings the cursor into view. Rows rebuilt by a
new sort, filter, size, or cleared picks start again from the top and
show the cursor; a pick repainted in place keeps the view, unless the
table shrinks under it. A left press on the table focuses it, keeping any query or filter
draft, and the release on a row moves the cursor there, or opens or
closes the details on the cursor's row, as Enter does. The header and
the padding are no row's. With a dropdown open, the wheel over the
uncovered table scrolls it and leaves the dropdown open, and a press
there only closes the dropdown and focuses the table. Nothing under a
dialog, an open dropdown, or a notice takes the mouse, and pointer input
never picks, grabs, copies, or opens a page. For this the
interface asks for press-and-release mouse reports in SGR form (modes
1000 and 1006, never motion) whenever it takes the terminal, and resets
both whenever it hands the terminal back, so a mode set before it
started is off afterwards. While it runs, the terminal's own text
selection needs the terminal's bypass modifier (often Shift).

The standalone interface restores the terminal before stopping on an
external SIGTSTP. On foreground resume it repaints the same dialog. If
input and display are on different terminals, it checks both before
taking either, and lays out for the display (standard output) alone,
at its size on entry, on each resize and on each resume. If either is
the job's controlling terminal, the job must be in its foreground; a
borrowed terminal is also supported. A job started or continued in the
background waits while another job is in the foreground; so does one
stopped by SIGSTOP and continued in the background, which starts no new
read or write until it is in the foreground again, then repaints. A
write already under way when it was stopped can finish once continued,
or on the controlling terminal be stopped again until the foreground.
Input from the controlling terminal is never read in the background;
borrowed input read with the display as the controlling terminal can
take one more read when a stop lands just after its foreground check.
If the operating system reports that the display is lost, the app exits
with an error rather than waiting for foreground access.

External SIGINT bypasses the quit dialog: the app leaves fullscreen,
stops any search and Up Next work, finishes confirmed grabs, then prints
their report. It exits 0 when idle
or successful, 1 for a rejected or unknown grab. An interrupt in the
background does not redraw the screen or restore it a second time.
Ordinary report output still obeys shell job control: with `stty tostop`
a background job may have to wait for the foreground to print its report.
If the caller blocked or ignored SIGINT or SIGTSTP, the app leaves that
signal alone. A browser launcher starts with the signal mask that
`find-torrent` inherited.

Pastes belong to the interface. When the interface quits, stops, or is
interrupted, it first reads any paste in progress through its end, so no
pasted text reaches the shell. Once a stop or interrupt is pending, the
first paste end read is where the interface's input ends: the bytes
after it, even when they arrive together with the end, stay queued for
the shell (or, after a stop, for whatever reads the terminal next). A
stop withdrawn by SIGCONT before it is taken leaves those bytes to the
interface. Typing queued behind an exit with no paste after it may be
consumed. Until the next byte arrives, a held raw ESC or `ESC [` delays a
stop, interrupt, or exit. A paste that never ends delays them until the
terminal closes. Reading the rest of a paste at an exit follows the same
foreground rule as any other read: if the job is stopped by SIGSTOP and
continued in the background meanwhile, it waits for the foreground to
read on. Either terminal hanging up, in the foreground or not, ends
that wait. Once the interface notices that the display hung up, it reads
at most the input queued at that moment, through the paste's end, and
only from an input terminal it can still read without the display (in
its own foreground, or with no job control); input queued later is not
read. A borrowed input terminal whose foreground is the lost display's
is not read at all. SIGKILL or an abort skips the restore. When the
display is lost, only the input terminal's settings are guaranteed to be
restored.

## CLI verification

Install `just` to run the local gates. `just build` produces
`target/release/find-torrent`. `just check` runs formatting, Clippy,
workspace tests (including terminal and PTY tests) and the library-only check. `just verify` adds
the release CLI suite. CI mirrors `just verify` on Linux and macOS.
`just bench` times synthetic batches separately: title analysis, merge and
snapshot, row derivation, refinement, sorting, restoration and settled table
preparation at 80, 100 and 160 columns. Compare repeated runs on the same
idle machine. These CPU timings exclude scheduling, library and network I/O,
and terminal paint.
See the [distribution checklist](docs/release-readiness.md) before sharing builds.

`just cli` builds the debug binary and runs the 293-check black-box suite.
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

- [Compatibility and Python differences](docs/compatibility.md)
- [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md)
- [Report a vulnerability privately](SECURITY.md)
