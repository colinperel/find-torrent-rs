# Compatibility

The supported automation interface is the Rust CLI. Preserve argument
and configuration precedence, JSON fields and exit codes across compatible
releases. Use `--json` rather than parsing colored listings or TUI output.
Positions refer to one ranked result set, not to stable releases. Keep
stderr separate from stdout: partial indexer failures can produce warnings
alongside usable JSON. See the [CLI reference](../README.md#cli) and
[configuration](configuration.md) for details.

The Rust library is an implementation interface, not a versioned SDK.
The historical Python client is an optional comparison tool for selected
fixtures, not an authority on ranking or terminal design.

## Differences from the Python version

Rust rejects results that name an indexer outside the requested IDs.
Python accepts them. This prevents a restricted search from submitting a
grab to the wrong indexer.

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
