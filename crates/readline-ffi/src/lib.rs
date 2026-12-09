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
//!   shell is involved. Nothing is written to disk. Descriptors the program
//!   left open across `exec` are closed first, as far as `/dev/fd` lists
//!   them; the child is not a sandbox.
//! * **Answers.** The child sends its answer only after Readline restored
//!   the terminal and all output was flushed without error. The program
//!   reads the socket while it waits, so neither side can block the other.
//! * **Pastes.** Every byte Readline reads passes through [`frame::Frames`],
//!   which tracks bracketed pastes on the wire bytes themselves, whatever
//!   Readline's mode. A line is answered only when the byte that ended it
//!   was Enter typed after every paste had ended; otherwise the prompt
//!   ends with no answer, and only once the rest of the paste is read
//!   through its literal end delimiter, with the terminal still in
//!   Readline's modes, so none of it reaches the next reader of the
//!   terminal. A signal the program relays meanwhile (an interrupt, an
//!   ending signal, Ctrl-Z) waits until the paste's end delimiter is read,
//!   however long that takes, so a paste without one holds the prompt.
//!   A SIGCONT before then withdraws a held stop, as the kernel does for
//!   any pending one; a stop a paste held back forfeits the answer. Only lost input or the program's death cuts a
//!   paste short; a prompt so ended leaves the next one inside it.
//!   Readline never sees end of input or a read error: the child restores
//!   the terminal and reports end of input itself.
//! * **Signals.** The program alone decides what a signal does to its
//!   prompt. In the program, [`Editor::read_line`] borrows the dispositions
//!   of the ending signals for the length of the prompt, relays them to
//!   the child over the socket, and afterwards sends them to itself again
//!   under its own dispositions. Stops are never caught: [`standalone`]
//!   keeps SIGTSTP blocked on every thread of the program but one, which
//!   blocks it too while a prompt is open, so a stop stays pending in the
//!   kernel, which withdraws it on SIGCONT. The program tells the child of
//!   a pending stop, and lets it through on that thread once the child has
//!   restored the terminal (after any paste's end). The child ignores
//!   those signals from anywhere
//!   else, so one from the keyboard, which reaches both processes, acts
//!   once and never outlives its prompt; on a relay it runs the cleanup
//!   Readline documents for applications that handle signals themselves.
//!   Readline's own signal handling is off; the child handles only
//!   SIGWINCH. The program starts the child with those signals blocked,
//!   and the child unblocks every signal once their dispositions are set,
//!   whatever mask the program's thread had. The child's exit is seen when its socket
//!   closes, so no signal mask or SIGCHLD disposition can strand the wait.
//! * **Geometry.** Readline sizes the line from standard output's window,
//!   where it draws, rechecked before every key and on SIGWINCH.

#![cfg(unix)]

mod child;
mod editor;
mod frame;
mod os;
mod standalone;
mod sys;
mod wire;

pub use editor::Editor;
pub use standalone::standalone;

/// Read-only queries of this process's signal state, for a program that
/// owns its job-control signals outside a prompt (the fullscreen
/// interface) without `unsafe` of its own.
pub mod signals {
    use std::ffi::c_int;

    /// `signal` is pending for the calling thread or its process: generated
    /// while blocked, and neither delivered nor withdrawn since.
    pub fn is_pending(signal: c_int) -> bool {
        crate::os::is_pending(signal)
    }

    /// `signal`'s disposition is to ignore it.
    pub fn is_ignored(signal: c_int) -> bool {
        crate::os::is_ignored(signal)
    }
}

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
