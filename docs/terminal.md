# Terminal behavior

## Fullscreen controls

```sh
trova --tui                              # open splash & query prompt
trova --tui "Big Buck Bunny"             # search immediately
trova --tui --browse -c movies           # browse a named category
```

**Reading the results.** Press `/` for a new indexer search or `Ctrl+F` to
narrow the current results by title without another request. The filter line
pairs shortcuts with the values in effect. A count like `f +2` means two values
didn't fit; press `f` to open the panel. Exclusions are listed largest first.
“253 of 589 shown” with 44 folded and 292 excluded means 297 releases made it
into the table. A badge like `▸7` counts all seven versions, including the one
shown. Press `z` to compare them or `Enter` to read a full release name.
If the indexers returned nothing, try another query or change the category
or indexer. If local filters hid the rows, the empty table suggests which
ones to change. Leave the field with `Ctrl+G` to use result shortcuts.

**Season sort (fullscreen only).** Press `s` until the filter line says
`s season`, or choose Season under `f`. Defaults are unchanged. Series and
numbered seasons come first (S02 before S10), with quality order inside
each season. Uncertain names, ranges and partial packs stay loose. A missing
year can match a single known year, not two remakes. The row limit applies
before season folding: `+` admits more candidates, not more groups of packs.

`▸3` means three listings including the release shown. `+E` means at least
one includes “+ Extras”. Press `z` on any member to expand or fold; folding
returns to the head. As indexers answer, Season keeps the current pack in
view, even on the first row, opening its fold if needed. This is a browsing aid, not proof of identical files,
completeness or ownership. Details, links, warnings and Space apply only
to the current release. `a` picks grabbable shown rows including those
below the viewport, not hidden siblings. Folded picks stay marked and
`d` reviews available picks, including those inside folds. Check the full
titles before confirming; multiple picks for the same season are flagged
but not removed. Switch sorts to stop folding packs.

**Title and year.** Indexers can return loose matches. For a search like
`From (2022)`, automatic quality sorting in the TUI favors releases starting
with the same title and year. Put the year in parentheses or square brackets;
plain numbers can be part of a title. This applies within each audio preference
tier. Other matches remain eligible. A missing year or a leading release group
can prevent a match. This preference doesn't apply to Browse, exact
Up Next episode searches or the CLI (including `--grab-top`).

Choosing the displayed sort or kind in the filter panel pins it even if
it was already selected automatically. Press `0` from results to return
to your launch settings.

**Up Next.** Requires both a configured TV library (`[library].tv_dir` or
`TROVA_TV_DIR`) and `airdates = true`. Unchecked shows have their own
section. Open Other to see checked shows that are caught up, have ended or need
attention. Use `Space` on either heading to expand or collapse it. A READY row
shows the next episodes and any older gaps; `i` shows the dates.

A checkmark means Prowlarr accepted the grab, not that a download finished.
During this session, Up Next also remembers successful grabs from ordinary
searches, even before you first open it. For a season pack it counts only
episodes beyond the latest one in your library that had aired by the day
of submission, using the first matching schedule available. Later airings
remain eligible. A failed or uncertain grab doesn't count as a success.

### Quick keys

- **Search & browse:** `/` focus query, `b` browse by category, `↓` pick
  category or indexer in the filter panel, `Ctrl+R` query history, `Ctrl+N` Up
  Next (requires TV library and `airdates = true`; `r` checks remaining shows,
  `Shift+R` refreshes all), `r` retry or repeat request.
- **Filter & sort:** `Ctrl+F` filter titles, `f` toggle filter panel (`SEARCH`
  re-runs on `Enter`; `REFINE` updates live; `Space` toggles checkboxes), `p`
  protocol, `s` sort, `l` hide/show owned releases, `L` rescan libraries, `x`
  hide/show suspect releases, `e` English-only, `t` all seasons / query season,
  `m` kind (all / packs / episodes), `v` resolution, `0` reset.
- **Pick & grab:** `j`/`k` navigate, `z` expand/collapse versions or packs, `Enter`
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
the filter or clear picks with `A` before grabbing. When all picks are
hidden, `d` won't silently switch to the cursor row. You can still press
`A` from an empty results pane.

![Review of the picked release with Cancel selected](images/review.png)

**Review before sending.** Press `d` and wait for the question and choices.
Only then does lowercase `y` or Enter on the confirm button submit. Cancel is
the default. A confirmation key already queued when the question appears
doesn't submit. Wait for the choices rather than typing `dy` together.
Unmarked input that hasn't reached the terminal yet, including part of
a slow paste, can arrive as a new key. Don't script fullscreen grabs.
If an airdate check is in progress, you can cancel but not submit. A new
answer or a library scan that changes an ownership warning resets focus
to Cancel. Review the updated warnings for the original picks before
confirming.

The review flags successful or uncertain submissions from this session, including
mirrors identified by the same content hash. It still allows an intentional
repeat. Check Prowlarr history first if delivery was uncertain.

## Over SSH

Allocate a terminal, for example `ssh -t my-server trova --tui`.
The program, its configuration and its state live on the remote machine.
Keep credentials there, not in the SSH command. Use **Ctrl+G** to go back
if Esc appears to wait for another key. A terminal or multiplexer that
doesn't report Esc separately can't distinguish it immediately from the
start of a paste or an Alt chord.

## Troubleshooting

- **A grab doesn't start:** press `d`, wait for the review, then press
  lowercase `y`. Enlarge the terminal if the question or choices are cut
  off. If a previous attempt has an unknown outcome, check Prowlarr history
  before trying again. A disconnect doesn't prove that delivery failed.
- **Selection with the mouse doesn't work:** hold your terminal's mouse
  bypass modifier (often Shift) to select terminal text.
- **The terminal looks wrong after a forced exit:** once the process has
  stopped and the shell has control, use `stty sane` and `reset` there,
  or reconnect. Avoid pasting commands into a session still reading input.

## Mouse and scrolling

Read `row 5/41 · view 3–38` as “the cursor is on row 5 of 41, and rows
3 through 38 are on screen.” The results table has no visible scrollbar: its last column is blank
padding, so Age stays in place whether or not the rows overflow. The
wheel over the table scrolls it two rows a notch. The cursor stays on
its release while that row is visible. When the row leaves the viewport,
the cursor moves to the nearest visible row and the details follow it.
Scrolling doesn't pick a release. PageUp and PageDown scroll the view a page
and then move the cursor as far, so the cursor keeps its place on
screen; a half page only brings the cursor into view. A new sort, filter,
resize or clearing picks resets the view to the top and reveals the cursor.
Resizing doesn't rerank releases. A pick repainted in place keeps the view
unless the table shrinks under it. A left press on the table focuses it, keeping any query or filter
draft, and the release on a row moves the cursor there, or opens or
closes the details on the cursor's row, as Enter does. The header and
the padding are no row's. With a dropdown open, the wheel over the uncovered table scrolls it and
leaves the dropdown open, and a press on the uncovered table only closes
the dropdown and focuses the table. While a dialog is open, mouse input on
the table is ignored even outside the dialog; clicks or scrolls on an open
dropdown or notice also do not pass through to the table, and pointer
input never picks, grabs, copies, or opens a page. For this the
interface asks for press-and-release mouse reports in SGR form (modes
1000 and 1006, never motion) whenever it takes the terminal, and resets
both whenever it hands the terminal back, so a mode set before it
started is off afterwards. While it runs, the terminal's own text
selection needs the terminal's bypass modifier (often Shift).

## Job control and interrupts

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
SIGTERM and SIGHUP also request an orderly exit. The app restores the
terminal, finishes confirmed grabs and attempts to report them, then exits
by signal. An open paste or a partial paste marker can delay shutdown.
If the caller blocked or ignored SIGINT, SIGTSTP, SIGTERM or SIGHUP, the
app leaves that signal alone. A browser launcher starts with the signal
mask that `trova` inherited.

## Paste and disconnects

In interactive CLI prompts on escape-capable terminals, GNU Readline
requests bracketed paste even when color is disabled. When the terminal
wraps a paste in start/end markers, pasted newlines do not submit a prompt
without an explicit Enter typed afterward. On a terminal without escapes
(`TERM=dumb`, `TERM=unknown` or `TTY_COMPATIBLE=0`), or one that doesn't
honor bracketed paste, unmarked pasted lines are indistinguishable from
typing and can answer prompts or confirm a grab.

Keep input and display on the same terminal for CLI prompts. If they are
separate and the display disconnects, an idle prompt can keep waiting for
input. Cancel with SIGINT (normally Ctrl+C) rather than typing an answer
blind. During a paste, cancellation waits for the end marker or input loss.

In the fullscreen interface, pastes belong to the interface. When the
interface quits, stops, or is interrupted, it first reads any paste in
progress through its end, so no pasted text reaches the shell. Once a stop
or interrupt is pending, the first paste end read is where the interface's input ends: the bytes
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
