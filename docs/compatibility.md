# Compatibility

## Supported interface

The supported automation interface is the Rust CLI. Preserve argument
and configuration precedence, JSON fields and exit codes across compatible
releases. Use `--json` rather than parsing colored listings or TUI output.
Positions refer to one ranked result set, not to stable releases. Keep
stderr separate from stdout: partial indexer failures can produce warnings
alongside usable JSON. Run `trova --help` for switches. The wording and
layout of help and diagnostics are not machine-readable formats.

The Rust library is an implementation interface, not a versioned SDK.
The historical Python client is an optional comparison tool for selected
fixtures, not an authority on ranking or terminal design.

### CLI and configuration

On a terminal, a plain search offers a selection prompt; press Enter to leave
without grabbing. Without a terminal it only lists. Unattended grabs require
both an explicit selection (`--grab` or `--grab-top`) and `--yes`. The row
limit (`--show`) applies after filters and mirror selection; `--limit` instead
sets the number requested from each indexer. Warnings go to stderr, including
with `--json`. [JSON output](#json-output) includes
suspect rows with a reason even when the human listing hides them. For example,
disk images such as `.iso` are flagged as archives; use `--include-suspect` to
inspect them in a human listing.

Explicit flags override the corresponding TOML defaults. Preserve
[credential precedence and endpoint consent](configuration.md#connect),
strict key and type checks, and [opt-in privacy defaults](configuration.md#library-and-privacy).
An invalid explicit source must not fall back to a different credential.
The standalone command doesn't infer a media directory or XML path.

Discovery keeps one copy of identical indexer records in first-seen order.
If valid records for an ID disagree on the name or enabled state, all rows
for that ID count as invalid, even with `--indexer`. The ID is never searched.
Other usable IDs can still return incomplete results. Each search discards
rows naming another indexer ID. A row without an ID can be listed but
cannot be grabbed.

### CLI exit codes

- `0` — successful listing or all requested grabs succeeded (a closed listing
  pipe also exits `0`)
- `1` — no results, operational error, cancelled grab, or failed/incomplete
  batch
- `2` — invalid arguments or configuration error
- `130` — interrupted (`Ctrl+C`)
- `141` — broken output pipe during a requested grab

Losing stderr while reporting an optional warning must not suppress a
working listing. A broken pipe during a requested grab is **not** evidence
of successful delivery. For fullscreen signals see [job control](terminal.md#job-control-and-interrupts).

## Unattended grabs

`--grab SPEC --yes` and `--grab-top --yes` refuse incomplete results by
default (exit 1, no submission). This covers failed indexers, invalid
rows skipped in discovery or search, and failures of a requested schedule
check. A disabled lookup or a valid no-match response is not a failure.
Listings still use the available data with warnings on stderr. For a
deliberate best-effort selection use `--allow-incomplete` with the
explicit unattended action. It does not relax normal eligibility checks
or retry uncertain submissions. Check Prowlarr before retrying a failed
batch: exit 1 alone does **not** prove nothing was submitted.

## JSON output

`--json` writes one array to stdout. A successful empty search writes
`[]` and exits 1. A nonempty listing exits 0 even if incomplete; keep
stderr for warnings. Operational errors can exit 1 without a document.
Never feed positions back into a later search as stable identifiers:
replies, ranking, and even the inclusion of suspect rows can differ.

```json
[
  {
    "position": 1,
    "title": "Example.Show.S01E02.1080p",
    "indexer": "Fixture",
    "protocol": "torrent",
    "seeders": 42,
    "size": 1500000000,
    "publishDate": "2026-01-03T12:00:00+00:00",
    "infoHash": null,
    "canGrab": true,
    "inLibrary": false,
    "libraryMatch": null,
    "suspect": null,
    "languages": [],
    "kind": "episode"
  }
]
```

| Field | Meaning |
| --- | --- |
| `position` | One-based integer in this filtered, ranked and capped JSON listing. |
| `title`, `indexer` | Strings from the provider; missing indexer names use `?`. Treat text as untrusted. |
| `protocol` | `torrent`, `usenet` or `unknown`. |
| `seeders`, `size` | Nonnegative seeder count and positive byte count, each an integer or null. Use arbitrary-precision JSON numbers, not floating point. |
| `publishDate` | UTC RFC 3339 string (optional microseconds), or null for missing, invalid or pre-2000 timestamps. |
| `infoHash` | Provider string or null; not guaranteed to be a validated hash. |
| `canGrab` | Boolean: a submission target exists, not a safety assessment or a guarantee of success. |
| `inLibrary`, `libraryMatch` | Boolean and matching label or null. False/null also covers absent or unavailable library data. |
| `suspect` | `archive`, `unaired` or null. Null is not evidence that an external check succeeded. |
| `languages` | Array of language names inferred from title metadata, possibly empty. |
| `kind` | `pack`, `episode` or null for uncertain classification. |

## Maintenance decisions

A Python match by itself doesn't define a contract. The optional
[`just parity` comparison](../CONTRIBUTING.md#local-checks) checks selected
requests, JSON bytes and grab decisions, not every CLI invocation, XML file
or terminal. Keep existing accepted inputs until a proposed change has a
before/after fixture. Document any intentional break in the changelog.

- **Argument parsing.** Keep the [clap adapter](../src/cli/args.rs).
  Plain clap parsing would change which dash-prefixed words are data
  (e.g. `-2.Film.2026`) and when help bypasses an earlier error.
  The exact argparse action order is historical, but changing a query,
  consuming a selector or loading settings on help is observable.
  Check bundled flags, `--`, negative values and conflicts in
  [parser tests](../tests/cli_args.rs) and [real invocations](../tests/cli_entrypoint_test.rs).
- **Numbers.** Don't replace exact counts with machine integers or size
  arithmetic with floats. IDs above 128 bits must survive a POST, and
  `3.0000000000000000001B` rounds up to four bytes, not three. Python's
  decimal precision, digit limits and unusual integer spellings are
  inherited conventions, not reasons to accept floats as IDs. Compare
  [domain boundaries](../tests/domain_test.rs), [radix defaults](../tests/config_test.rs)
  and [unattended grabs](../tests/cli_entrypoint_test.rs) before changing them.
- **XML.** Keep the [namespace-aware parser](../src/config/credentials.rs)
  (pinned pure-Rust Expat). Searching for a tag or returning at the first
  key could select a namespaced lookalike or accept a malformed suffix.
  A UTF-8-only reader would reject supported UTF-16 and legacy declarations.
  Preserve validation of the entire document and rejection of external
  identifiers and internal subsets before processing them. The first
  unnamespaced `ApiKey` descendant, text up to a child element, bare
  `DOCTYPE` acceptance and version `1.` followed by digits are covered by
  [configuration fixtures](../tests/config_test.rs), not a promise to emulate
  every Python XML codec.
- **Rendering.** Exact Rich spacing and table versions are reference
  behavior, not a scraping API. Don't substitute byte or character counts
  for cell widths: a truncated wide title can hide the distinction between
  two picks. Compare [plain and styled layouts](../tests/terminal_test.rs),
  [Unicode versions](../tests/unicode_version_test.rs), narrow screens and
  no-color output. Retain real pipe and PTY checks for control-character
  sanitization, readable confirmations, cancellation and restoration.

## Differences from the Python version

These notes explain current behavior, not additional promises of Python
parity. Where they overlap the supported interface above, the Rust CLI
contract takes precedence.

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

### Numeric conventions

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

### Terminal conventions

Fullscreen shortcuts match the decoded key and its modifiers. A decoded
uppercase `Y`, or a `y` that still carries Shift, does not confirm a grab.
If the input decoder receives `y` with extra keyboard-protocol metadata
(such as a press-event field), it can deliver the same unmodified key as
plain `y`: it can confirm after the review is visible, even where the Python
TUI reads the sequence as text. A multiplexer can also discard a modifier
before the app sees it. Don't script confirmations by sending keys to the
TUI. It ignores affirmative input queued before the review was displayed;
use the [CLI](#unattended-grabs) for automation.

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
read once per process. Third-party notices for the adapted Rich/Textual layout
and width tables, CPython XML codecs, and date parser are in `third_party/`.

Prompts are edited by GNU Readline rather than the libedit that macOS's
Python uses. Answers match for the keys the reference handles, with these
differences: Readline is given the prompt, so a resize or an edit redraws it
in place instead of duplicating text, laid out for standard output's window;
Delete works on terminals without capabilities; a paste stays one edit until
Enter typed after it, with or without color, and a paste Readline would read
as keys ends the prompt without an answer once the whole paste is read,
leaving none of it for the shell; Ctrl-C or Ctrl-Z during a paste takes
effect once the paste has ended (a paste that never ends holds the prompt
until the terminal closes), a continue sent before then cancels such a
Ctrl-Z, and a Ctrl-Z that waited for a paste means the prompt gives no
answer; the kill ring does not carry across prompts, so Ctrl-Y yanks only
text killed at the same prompt; and the inputrc is not read, so personal
bindings and settings do not apply (Ctrl-W, Ctrl-U, Tab, and Delete give the
reference's answers). A terminal without escapes (`TERM=dumb` or
`TTY_COMPATIBLE=0`) cannot be asked to mark pastes, so there, as in the
reference, a paste is indistinguishable from typing: pasted lines arrive as
typed answers and can confirm a grab.
