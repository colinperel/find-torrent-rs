# readline-ffi

A private binding to the installed GNU Readline 8 for find-torrent's
selection and confirmation prompts. It is the only crate in the workspace
that uses `unsafe`; the application crate forbids it. The design and safety
rules are at the top of `src/lib.rs`.

## How a prompt runs

Each prompt runs Readline in a fresh child process: the program's own
binary started again with a private argument, which `main` hands to
`run_child_if_requested` before reading settings or credentials. Readline's
globals, locale, terminal state, and signal handling live and die in the
child; the program's state is untouched.

- **Environment.** The child gets only `LANG`, `LC_ALL`, `LC_CTYPE`,
  `TERMINFO`, and `TERMINFO_DIRS`, plus `INPUTRC=/dev/null`. No shell runs
  it, and nothing is written to disk.
- **No inputrc.** The user's `~/.inputrc` (and `/etc/inputrc`) are not
  read; the prompt uses Readline's defaults plus the program's own
  bindings. Emacs and vi editing, arrows, and history all work.
- **Protocol.** Standard input and output are the terminal; standard error
  is a socket. The prompt, terminal type, paste flag, and up to 1000 lines
  of session history (1 MiB, newest kept) go over it in a length-prefixed
  request; the answer (at most 1 MiB) and paste notices come back. Nothing
  travels on the command line. The program reads replies while it sends
  and waits, so a large answer cannot deadlock it.
- **Answers.** An answer is sent only after Readline restored the terminal
  and flushed its output without error; a failed write withholds it.
- **Pastes.** On terminals with escapes, Readline is asked to bracket
  pastes, and every byte it reads is checked against the terminal's paste
  markers. A line is answered only when the byte that ended it was Enter
  typed after the whole paste; a paste that would submit by any other
  route (quoted insert, vi command mode, a key prefix) ends the prompt
  with no answer. A paste end is recognized only as the literal
  `ESC [ 2 0 1 ~`. A prompt that ends inside a paste leaves the next prompt
  inside it until that delimiter arrives. Pasted text that itself contains
  the end delimiter cannot be told apart from a real end. On a terminal
  without escapes (`TERM=dumb`, `TTY_COMPATIBLE=0`), a paste is
  indistinguishable from typing: a pasted line with a newline answers the
  prompt and can confirm a grab.
- **Signals.** Only the standalone program takes signals over, and only
  while a prompt is open (`Editor::standalone`); the library and its domain
  and configuration code never touch signal dispositions, and a program's
  own dispositions are restored afterwards. SIGINT, SIGTERM, SIGHUP,
  SIGQUIT, and SIGALRM sent to the program are relayed to the child, which
  restores the terminal and ends; the program then returns `Interrupted`
  (SIGINT) or ends by the same signal. Ctrl-Z restores the terminal before
  the job stops and redraws the line when it continues. If the program
  dies, the child notices, restores the terminal, and exits.
- **Geometry.** The line is laid out for standard output's window, where
  Readline draws, even when standard input is another terminal.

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
  `rl_catch_sigwinch`, `rl_getc_function`, `rl_readline_state`,
  `rl_instream`, `rl_outstream`, `rl_prompt`, `rl_display_prompt`;
- functions: `readline`, `rl_initialize`, `rl_parse_and_bind`,
  `rl_resize_terminal`, `rl_reset_screen_size`, `rl_set_prompt`,
  `rl_forced_update_display`, `rl_clear_visible_line`,
  `rl_echo_signal_char`, `rl_free_line_state`, `rl_cleanup_after_signal`,
  `rl_reset_after_signal`, `rl_free`, `add_history`.

From libc: process, signal, terminal, and stream calls (`poll`, `read`,
`write`, `send`, `fcntl`, `fstat`, `ioctl`, `sigaction`,
`pthread_sigmask`, `kill`, `raise`, `waitpid`, `tcgetattr`, `tcsetattr`,
`tcgetpgrp`, `getpgrp`, `setlocale`, `fflush`, `ferror`, `_exit`). The
`vte` crate parses the terminal's escape sequences for paste tracking.

## Building

The crate is an optional dependency of find-torrent, behind the default
`readline` feature, and only the `find-torrent` binary uses it. A program
using the find-torrent library never links Readline. With default
features it still builds this crate, so it needs Readline's headers to
build; `default-features = false` drops the crate entirely. A terminal
prompt then needs a line editor installed through
`find_torrent::terminal::install_line_editor`, or it fails with
`Unsupported`; prompts off a terminal need none.

The build script links the system's GNU Readline dynamically. It looks, in
order, at:

1. `FIND_TORRENT_READLINE_PREFIX`, a prefix holding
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
or later. find-torrent is a private program that is not distributed; the
GPL's conditions apply when a program is conveyed to others, not to
private use. If a binary that links Readline is ever given to anyone else,
the whole program must then be offered under GPL-3.0-or-later terms, with
its complete corresponding source and the license text. This crate carries
no license of its own and is not published (`publish = false`).
