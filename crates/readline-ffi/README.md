# readline-ffi

A binding to the installed GNU Readline 8 for trova's
selection and confirmation prompts. It is the only crate in the workspace
that uses `unsafe`; the application crate forbids it. The design and safety
rules are at the top of `src/lib.rs`. Its `signals` module also answers two
read-only questions, whether a signal is pending and whether it is ignored,
for the program's fullscreen interface. It handles SIGTSTP, SIGINT,
SIGTERM and SIGHUP without `unsafe` of its own, respecting inherited
signal masks and ignored signals.

## How a prompt runs

Each prompt runs Readline in a fresh child process: the program's own
binary started again with a private argument, which `main` hands to
`run_child_if_requested` before reading settings or credentials. Readline's
globals, locale, terminal state, and signal handling live and die in the
child; the program's state is untouched.

- **Environment.** The child gets only `LANG`, `LC_ALL`, `LC_CTYPE`,
  `TERMINFO`, and `TERMINFO_DIRS`, plus `INPUTRC=/dev/null`. No shell runs
  it, and nothing is written to disk. It closes any descriptor the program
  left open across `exec` before anything else, as far as `/dev/fd` lists
  them. This keeps the program's files and pipes out of the prompt's
  lifetime; it is not a sandbox.
- **No inputrc.** The user's `~/.inputrc` (and `/etc/inputrc`) are not
  read; the prompt uses Readline's defaults plus the program's own
  bindings. Emacs and vi editing, arrows, and history all work. The kill
  ring is the prompt's own: Ctrl-Y yanks text killed at the same prompt,
  not at an earlier one, where the reference would.
- **Protocol.** Standard input and output are the terminal; standard error
  is a socket. The prompt, terminal type, paste flag, and up to 1000 lines
  of session history (1 MiB, newest kept) go over it in a length-prefixed
  request; the answer (at most 1 MiB) and paste notices come back. Nothing
  travels on the command line. The program reads replies while it sends
  and waits, so a large answer cannot deadlock it.
- **Answers.** An answer is sent only after Readline restored the terminal
  and flushed its output without error; a failed write withholds it.
  Outside an open paste the child also watches for display loss, so
  a separate display hanging up ends an idle prompt with an output
  error. If input and display hang up together, end of input takes
  precedence. On macOS the child rechecks input after detecting a
  hangup on the display, without consuming a queued key.
- **Pastes.** On terminals with escapes, Readline is asked to bracket
  pastes, and every byte it reads is checked against the terminal's paste
  markers. A line is answered only when the byte that ended it was Enter
  typed after the whole paste; a paste that would submit by any other
  route (quoted insert, vi command mode, a key prefix) ends the prompt
  with no answer, but first reads and discards the rest of the paste with
  the terminal still raw, so no pasted line is left for whatever reads the
  terminal next; input typed after the paste stays queued. A paste end is
  recognized only as the literal `ESC [ 2 0 1 ~`; until it arrives, typing
  is read as part of the paste. Ctrl-C, Ctrl-Z, or an ending signal sent
  to the program meanwhile, or during the discarding above, takes effect
  only once that delimiter is read, so the caller, a stopped job's shell,
  or the next reader never gets the terminal with part of a paste unread
  and input after the paste stays queued. A paste whose end never arrives
  therefore holds the prompt, with everything typed read as pasted text,
  until a later paste's end delimiter arrives (pasting anything again
  ends it), the terminal closes, or the program is killed. The end can go
  missing when Ctrl-C, Ctrl-\, or Ctrl-Z is pressed while part of a paste
  is still unread: the terminal driver discards unread input for those
  keys (Readline does not set `NOFLSH`). A held stop stays pending in the
  kernel, so a SIGCONT the program receives before the paste ends
  withdraws it (whatever the program does with SIGCONT), and a later
  Ctrl-Z requests it again: a job told to continue does not stop when the
  paste ends. A stop held back by a
  paste forfeits the prompt's answer: the line that paste interrupted
  never becomes one, and Enter after resuming ends the prompt without an
  answer. A stop once a paste has ended keeps the edit, as with typing
  alone. Losing the terminal or the program cuts a paste short; a
  prompt so ended inside a paste leaves the next prompt inside it until
  that delimiter arrives. Readline never sees end of input or a read
  error, which some 8.2 releases mishandle inside a paste: the child
  restores the terminal and reports end of input. Pasted text that itself
  contains the end delimiter cannot be told apart from a real end. On a
  terminal without escapes (`TERM=dumb`, `TTY_COMPATIBLE=0`), a paste is
  indistinguishable from typing: a pasted line with a newline answers the
  prompt and can confirm a grab.
- **Signals.** Only the standalone program takes signals over, and only
  while a prompt is open; the library and its domain and configuration
  code never touch signal dispositions, and a program's own dispositions
  are restored afterwards; SIGCHLD is left alone. SIGINT, SIGTERM, SIGHUP,
  SIGQUIT, and SIGALRM sent to the
  program, from the keyboard or not, are relayed to the child over the
  socket; the child restores the terminal and exits, and the program then
  returns `Interrupted` (SIGINT) or sends itself the same signal under its
  own disposition, which by default ends it, even when the prompting
  thread blocks that signal. Ctrl-Z, or SIGTSTP sent to the program alone,
  restores the terminal before the job stops and redraws the line when it
  continues. Neither SIGTSTP nor SIGCONT is ever caught, masked for this,
  or sent again: `readline_ffi::standalone`, called first in `main` on the
  original thread before any other starts, runs the program on a new
  thread with SIGTSTP blocked, which every thread it starts inherits, and
  keeps the original thread, with the mask and disposition it had, to
  take stops. While a prompt is open that thread blocks SIGTSTP too, so a
  stop stays pending in the kernel, and a SIGCONT withdraws it; the
  program asks the kernel (`sigpending` on that thread) whether one is
  pending when one is sent (woken by a kqueue `EVFILT_SIGNAL` on macOS
  or a `signalfd` on Linux, neither of which takes the signal), when a
  paste ends, and when the prompt ends, and lets it through by unblocking
  it there, under the program's own disposition, once the terminal is
  restored. A program that blocks SIGTSTP itself (on the original thread
  when it calls `standalone`) keeps its stop pending until it unblocks
  it, and one that ignores SIGTSTP is not stopped. The program's threads
  must not unblock SIGTSTP, and a process they start inherits it blocked
  (trova starts none but the prompt child, which unblocks every
  signal). Only Linux and macOS are supported. The
  child ignores these signals unless the
  program relays them, so a keyboard signal, which reaches both
  processes, acts once and cannot reach the next prompt late; a signal
  the program ignores, or blocks on every thread, does not end its
  prompt. The child starts with
  the signals it sets blocked and unblocks every signal once they are
  set. The program waits for the child only after its socket closes. If
  the program dies, the child notices, restores the terminal, and exits;
  if the child ends without an answer, the program turns paste marking off
  (whatever the terminal's modes, which do not record it) and restores
  the modes if they changed, unless another job is in the foreground.
- **Geometry.** The line is laid out for standard output's window, where
  Readline draws, even when standard input is another terminal. Known
  limitation: in tmux, narrowing the window under a line that wraps can
  leave rows of the old layout above the redrawn line; the line itself,
  the cursor, and the answer are right.

## Versions

GNU Readline 8.1 to 8.x is required, checked at build time from the header
and again in each child from `rl_gnu_readline_p` and `rl_readline_version`.
libedit (macOS's `/usr/lib/libreadline`) is rejected by both checks and by
the GNU-only symbols. `enable-active-region` is set only on 8.2 and later,
which have it. On 8.1, which mis-wraps a prompt wider than the screen after
a resize (fixed in 8.2, its `CHANGES` item j), the child does 8.2's redraw
steps itself through the public interface before Readline redraws.

## What it binds

From `readline/readline.h`, all public and documented:

- variables: `rl_gnu_readline_p`, `rl_readline_version`, `rl_readline_name`,
  `rl_terminal_name`, `rl_change_environment`, `rl_catch_signals`,
  `rl_catch_sigwinch`, `rl_getc_function`, `rl_deprep_term_function`,
  `rl_readline_state`, `rl_instream`, `rl_outstream`, `rl_prompt`,
  `rl_display_prompt` (all but the first two `static mut`, read and
  written through raw pointers, as Readline writes them);
- functions: `readline`, `rl_initialize`, `rl_parse_and_bind`,
  `rl_resize_terminal`, `rl_reset_screen_size`, `rl_set_prompt`,
  `rl_forced_update_display`, `rl_clear_visible_line`,
  `rl_echo_signal_char`, `rl_free_line_state`, `rl_cleanup_after_signal`,
  `rl_reset_after_signal`, `rl_deprep_terminal`, `rl_free`, `add_history`.

The terminal-reset hook `rl_deprep_term_function` runs Readline's own
`rl_deprep_terminal`; when a line was accepted inside a paste it first
reads the paste to its end.

From libc: process, signal, terminal, and stream calls (`poll`, `read`,
`write`, `send`, `close`, `fcntl`, `fstat`, `ioctl`, `sigaction`,
`pthread_sigmask`, `sigismember`, `sigpending`, `kill`, `raise`, `waitpid`,
`kqueue`, `kevent` and `select` (macOS), `signalfd` (Linux), `proc_pidinfo` (macOS),
`tcgetattr`, `tcsetattr`, `tcgetpgrp`, `getpgrp`, `setlocale`, `fflush`,
`ferror`, `_exit`). The
`vte` crate parses the terminal's escape sequences for paste tracking.

## Building

The crate is an optional dependency of trova, behind the default
`readline` feature, and only the `trova` binary uses it. A program
using the trova library never links Readline. With default
features it still builds this crate, so it needs Readline's headers to
build; `default-features = false` drops the crate entirely. A terminal
prompt then needs a line editor installed through
`trova::terminal::install_line_editor`, or it fails with
`Unsupported`; prompts off a terminal need none.

The build script links the system's GNU Readline dynamically. It looks, in
order, at:

1. `TROVA_READLINE_PREFIX`, a prefix holding
   `include/readline/readline.h` and `lib/libreadline.*`;
2. `pkg-config readline` (or the program in `PKG_CONFIG`);
3. the Homebrew keg (`/opt/homebrew/opt/readline`, then
   `/usr/local/opt/readline`) on macOS, `/usr/local` then `/usr` elsewhere.

Prerequisites: on Debian or Ubuntu, `libreadline-dev` (it brings
`libtinfo`); on macOS, Homebrew's `readline` formula. The macOS binary
refers to the keg by absolute path
(`/opt/homebrew/opt/readline/lib/libreadline.8.dylib`), so the formula must
stay installed where the binary runs. Check with `otool -L` (macOS) or
`ldd` (Linux).

## License

GNU Readline is licensed under the GNU General Public License, version 3
or later. This binding and the original trova code are licensed
under [GPL-3.0-or-later](../../LICENSE). Before distributing linked
binaries, see the [corresponding source checklist](../../docs/release-readiness.md).
The crate is not published to a registry (`publish = false`).
