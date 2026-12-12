# find-torrent

A standalone Rust terminal client for searching Prowlarr and selecting releases to grab. This private crate is not published to a registry.

With stable Rust (1.99 or newer) and `just` installed, use `just test`, `just lint`, and `just build` to run the workspace tests (unit, domain, config/HTTP, `TestBackend` TUI, and terminal/PTY suites), check formatting and Clippy, and build the release binary at `target/release/find-torrent`. To install the release binary into Cargo's bin directory (`~/.cargo/bin`), run `cargo install --path . --locked`.

Prompts are edited by the system's GNU Readline 8.1 or a later 8.x, linked dynamically into the `find-torrent` binary and run in a child process per prompt: install `libreadline-dev` on Debian or Ubuntu, or Homebrew's `readline` on macOS (macOS's own `libreadline` is libedit and is rejected). `FIND_TORRENT_READLINE_PREFIX` points the build at another installation. Readline is GPL-3.0-or-later; a binary linking it must not be given to others except under those terms. Programs using the library never link Readline; `default-features = false` also stops them building it. See `crates/readline-ffi/README.md`, which holds the workspace's only `unsafe` code.

See [configuration and privacy](docs/configuration.md) for a complete TOML example, library layout, and how to disable history or external lookups.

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

`just check` runs lint, tests and the library-only check. `just verify` adds
the release CLI suite. `just bench` measures fullscreen row derivation on
synthetic snapshots (one cold run followed by increasingly large snapshots
and local filter/sort changes). Compare repeated runs on the same idle
machine; these timings exclude network, terminal paint and library I/O.
See the [distribution checklist](docs/release-readiness.md) before sharing builds.

`just cli` builds the debug binary and runs the 293-check black-box suite.
`just cli-release` runs the same suite on the release binary. Both use
loopback fixtures and temporary configuration, not your Prowlarr settings.
These gates need Bash, Python 3, curl, and a populated Cargo cache; the
harness checks the binary against this checkout with Cargo offline. For a
separate `--target-dir`, set `FIND_TORRENT_BIN` to the built executable using
the same absolute target-directory spelling passed to Cargo (for example,
`/tmp` rather than `/private/tmp` on macOS).

To compare release JSON and actual requests against a read-only checkout of
the Python oracle with its development environment installed:

```sh
just build
python3 -I -B tests/json_parity.py --oracle /path/to/find-torrent
```

## Configuration and requests

The standalone configuration starts with Prowlarr at `http://127.0.0.1:9696/`.
Supply the key through `PROWLARR_API_KEY`, an explicitly named
`PROWLARR_CONFIG_XML`, or `api_key` in
`$XDG_CONFIG_HOME/find-torrent/config.toml` (normally
`~/.config/find-torrent/config.toml`). Use `chmod 600` for a TOML file
containing a key. A broken explicit XML path is an error, not a fallback.
The credential loader pins `expat` 0.1.0-beta.2, a pure Rust port, for
namespace-aware validation and to refuse external identifiers and internal
subsets before processing them. A bare `DOCTYPE` is allowed. The parser
requires a `1.` followed by digits in an explicit version declaration.
Like the Python reference, it uses Expat's XML 1.0 Fourth Edition name
rules and namespace separator.
Host applications can pass `find_torrent::config::HostDefaults` to
`load_settings` to provide an optional Prowlarr XML path and a media root
containing `Movies` and `TV Shows`. No Python adapter is needed.

A non-loopback `PROWLARR_URL` requires `PROWLARR_ALLOW_REMOTE=1`;
plaintext HTTP there additionally requires `PROWLARR_ALLOW_INSECURE_HTTP=1`.
The separate remote profile uses an HTTPS `remote_url` in TOML and cannot
be combined with `PROWLARR_URL`. Neither service follows redirects or
uses ambient proxies. A grab whose delivery is uncertain is not replayed:
check Prowlarr history before attempting it again.

The optional TVmaze lookup sends the show name, not the release title or
Prowlarr key. Set `airdates = false` in TOML to turn it off. A missing,
ambiguous or unavailable schedule does not block an ordinary release search.

## Differences from the Python version

By default a search ranks releases with only known non-English audio last.
Unlike the Python version, it does not promote explicit English over unknown
audio. Browse and explicit sorts do not apply this preference. The parity
suite checks the expected ordering differences for the two affected fixtures.

Usage errors exit 2, but clap's wording and choice of which invalid argument
to report can differ from argparse. The TUI lists accepted category names and
size units without echoing the rejected token: a pasted draft can contain
credentials or a private URL. Outside editable prompts and the
fullscreen interface, an unhandled SIGINT terminates the process by
signal rather than printing Python's `Aborted.` message; the shell
reports status 130 in either case.

Counts, categories, request limits, sizes and Prowlarr IDs use exact
nonnegative integers. Decimal integer options and incoming JSON integer tokens
follow CPython's default 4300-digit limit; `PYTHONINTMAXSTRDIGITS` is not read.
JSON floats are not counts, even when mathematically integral. `--max-size`
uses 28 significant digits for unit conversion, then rounds up to whole bytes.
When a size is too large for Python's human formatting, listings and interactive
confirmation show approximate scientific notation in bytes; JSON still reports
the exact size. An unattended grab (`--yes`) stops before sending anything if
its listing or confirmation would need that approximation. It also stops if
its displayed seeder floor (from a radix TOML integer) exceeds the decimal
digit limit. Integer entries in a TOML category list must fit that limit when
converted to decimal, as in Python.

Fullscreen shortcuts match the decoded key and its modifiers. A decoded
uppercase `Y`, or a `y` that still carries Shift, does not confirm a grab.
If the input decoder receives `y` with extra keyboard-protocol metadata
(such as a press-event field), it can deliver the same unmodified key as
plain `y`: it confirms, even where the Python TUI reads the sequence as
text. A multiplexer can also discard a modifier before the app sees it.

Pointer input acts only on the results table, and only for the left
button and the wheel; Shift or Ctrl with the wheel does nothing, while
Alt with it scrolls as the Python TUI does. An open dropdown takes no
pointer input, where the Python TUI picks the option clicked. A release
counts only after a fresh left press on the table: the Python TUI also
counts a release with no press of its own, after earlier presses on the
table, as a click, takes right and middle presses as left ones, and
shades the row under a hovering pointer. It requests any-motion reports
(1003) and urxvt coordinates (1015) as well.

Display widths follow Rich 14.3.4, including its `UNICODE_VERSION` table choice,
read once per process. Third-party notices for the adapted width tables and date
parser are in `third_party/`.

Prompts are edited by GNU Readline rather than the libedit that macOS's Python uses. Answers match for the keys the reference handles, with these differences: Readline is given the prompt, so a resize or an edit redraws it in place instead of duplicating text, laid out for standard output's window; Delete works on terminals without capabilities; a paste stays one edit until Enter typed after it, with or without color, and a paste Readline would read as keys ends the prompt without an answer once the whole paste is read, leaving none of it for the shell; Ctrl-C or Ctrl-Z during a paste takes effect once the paste has ended (a paste that never ends holds the prompt until the terminal closes), a continue sent before then cancels such a Ctrl-Z, and a Ctrl-Z that waited for a paste means the prompt gives no answer; the kill ring does not carry across prompts, so Ctrl-Y yanks only text killed at the same prompt; and the inputrc is not read, so personal bindings and settings do not apply (Ctrl-W, Ctrl-U, Tab, and Delete give the reference's answers). A terminal without escapes (`TERM=dumb` or `TTY_COMPATIBLE=0`) cannot be asked to mark pastes, so there, as in the reference, a paste is indistinguishable from typing: pasted lines arrive as typed answers and can confirm a grab.
