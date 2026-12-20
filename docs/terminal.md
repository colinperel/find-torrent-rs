# Terminal behavior

## Over SSH

Allocate a terminal, for example `ssh -t my-server find-torrent --tui`.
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
screen; a half page only brings the cursor into view. Rows rebuilt by a
new sort, filter, size, or cleared picks start again from the top and
show the cursor; a pick repainted in place keeps the view, unless the
table shrinks under it. A left press on the table focuses it, keeping any query or filter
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
If the caller blocked or ignored SIGINT or SIGTSTP, the app leaves that
signal alone. A browser launcher starts with the signal mask that
`find-torrent` inherited.

## Paste and disconnects

In interactive CLI prompts on escape-capable terminals, GNU Readline
requests bracketed paste; when the terminal honors bracketed paste and wraps
the paste in start/end markers, pasted newlines do not submit a prompt
without an explicit Enter typed afterward. On a terminal without escapes
(`TERM=dumb` or `TTY_COMPATIBLE=0`), or on an escape-capable terminal that
does not honor bracketed paste, unmarked pasted lines are indistinguishable
from typing and can answer prompts or confirm a grab.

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
