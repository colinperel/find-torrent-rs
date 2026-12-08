# readline-ffi

A private, minimal binding to the installed GNU Readline 8 for
find-torrent's selection and confirmation prompts. It is the only crate in
the workspace that uses `unsafe`; the application crate forbids it. The
safety invariants are listed at the top of `src/lib.rs`.

## What it binds

From `readline/readline.h` 8.x, and nothing else:

- variables: `rl_gnu_readline_p`, `rl_readline_version`, `rl_readline_name`,
  `rl_terminal_name`, `rl_change_environment`, `rl_catch_signals`,
  `rl_catch_sigwinch`, `rl_getc_function`, `rl_readline_state`,
  `rl_outstream`;
- functions: `rl_initialize`, `rl_parse_and_bind`, `rl_reset_terminal`,
  `rl_reset_screen_size`, `rl_resize_terminal`,
  `rl_callback_handler_install`, `rl_callback_read_char`,
  `rl_callback_handler_remove`, `rl_callback_sigcleanup`,
  `rl_free_line_state`, `rl_free`, `add_history`.

From libc: `poll`, `read`, `write`, `fileno`, `fflush`, `sigaction`,
`sigemptyset`, `raise`, and the thread's `errno` location.

Linking the crate runs nothing at load and leaves the process locale
alone. Readline sets `LC_CTYPE` from `LC_ALL`, `LC_CTYPE`, or `LANG` itself
when it first initializes, at the first prompt; see `src/lib.rs`.

## Building

The build script links the system's GNU Readline dynamically and checks
that its header is GNU Readline (it declares `rl_gnu_readline_p`) at
version 8.0 or later. It looks, in order, at:

1. `FIND_TORRENT_READLINE_PREFIX`, a prefix holding
   `include/readline/readline.h` and `lib/libreadline.*`;
2. `pkg-config readline` (or the program in `PKG_CONFIG`);
3. the Homebrew keg (`/opt/homebrew/opt/readline`, then
   `/usr/local/opt/readline`) on macOS, `/usr/local` then `/usr` elsewhere.

macOS's own `/usr/lib/libreadline` is libedit and is never used: the
header check rejects it, and the binding references GNU-only symbols, so
linking against it fails. At run time the first use checks
`rl_gnu_readline_p` and `rl_readline_version` again and refuses to prompt
otherwise.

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
its complete corresponding source and the license text. This crate carries no license of its own and
is not published (`publish = false`).
