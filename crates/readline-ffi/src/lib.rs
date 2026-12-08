//! Line editing with the installed GNU Readline 8, one prompt per child
//! process.
//!
//! This crate is the only place in find-torrent that uses `unsafe`. GNU
//! Readline is GPL-3.0-or-later; see this crate's `README.md`. Only the
//! `find-torrent` binary uses it: the library crate defines a line-editor
//! interface the binary fills with [`Editor`], so programs that use the
//! library alone never link Readline (and, without the default `readline`
//! feature, do not build it).
//!
//! # Design
//!
//! Readline keeps its key maps, settings, locale, terminal state, and
//! signal handling in process globals. Rather than share them with the
//! program, each prompt runs Readline in a fresh child: the program's own
//! binary started again with a private argument, which its `main` hands to
//! [`run_child_if_requested`] before doing anything else.
//!
//! * **Isolation.** The child sees standard input and output (the
//!   terminal), a socket in place of standard error, and only the locale and
//!   terminal-description variables, with `INPUTRC=/dev/null`: no
//!   credentials, no settings, and not the user's inputrc. The prompt,
//!   terminal type, and session history travel over the socket, in bounded,
//!   length-prefixed messages ([`wire`]), never on the command line. No
//!   shell is involved. Nothing is written to disk.
//! * **Answers.** The child sends its answer only after Readline restored
//!   the terminal and all output was flushed without error. The program
//!   reads the socket while it waits, so neither side can block the other.
//! * **Pastes.** Every byte Readline reads passes through [`frame::Frames`],
//!   which tracks bracketed pastes on the wire bytes themselves, whatever
//!   Readline's mode. A line is answered only when the byte that ended it
//!   was Enter typed after every paste had ended; otherwise the prompt
//!   ends with no answer. A prompt that ends inside a paste leaves the next
//!   one inside it too, until the paste's end delimiter is read.
//! * **Signals.** In the child, Readline's own signal handling is replaced
//!   by handlers that wake its wait for input, followed by the cleanup
//!   Readline documents for applications that handle signals themselves.
//!   In the program, [`Editor::read_line`] borrows the signal dispositions
//!   for the length of the prompt, relays ending signals to the child, and
//!   stops when the child stops; see [`Editor::standalone`].
//! * **Geometry.** Readline sizes the line from standard output's window,
//!   where it draws, rechecked before every key and on SIGWINCH.

#![cfg(unix)]

mod child;
mod editor;
mod frame;
mod os;
mod sys;
mod wire;

pub use editor::Editor;

/// The argument that starts this binary as a prompt child.
const CHILD_ARGUMENT: &str = "--find-torrent-readline-prompt-child";

/// When this process was started as a prompt child, serve the prompt and
/// exit; otherwise return at once.
///
/// Call this first in `main`, before reading settings or credentials or
/// starting threads: the child runs nothing else of the program.
pub fn run_child_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(CHILD_ARGUMENT.as_ref()) && args.next().is_none() {
        child::run();
    }
}
