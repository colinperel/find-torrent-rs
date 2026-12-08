//! Line input for the selection and confirmation prompts.
//!
//! On a terminal, a [`LineEditor`] edits the line. The `find-torrent`
//! program installs one backed by GNU Readline (emacs keys, arrows, session
//! history, bracketed paste, redrawing on resize); the library itself
//! carries no editor, so it neither links Readline nor touches signal
//! handling. Input that is not a terminal is read a line at a time, as
//! Python's `input()` does.

use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::OnceLock;

/// The terminal a prompt edits on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    /// Its terminal type (`TERM`), for cursor movement.
    pub name: Option<String>,
    /// It takes escape sequences: they are not turned off and it is not
    /// dumb. Without them, editing moves the cursor with backspaces and
    /// reprinted characters, and the terminal cannot be asked to mark
    /// pastes, so a paste is the same bytes as typing.
    pub escapes: bool,
}

/// Edits one line on the terminal of standard input and output.
pub trait LineEditor: Send + Sync {
    /// Show `prompt` (rendered, possibly with SGR escapes) and return the
    /// line entered without its terminator; `None` at end of input. Ctrl-C
    /// surfaces as `io::ErrorKind::Interrupted`.
    fn read_line(&self, prompt: &str, terminal: &Terminal) -> io::Result<Option<Vec<u8>>>;
}

impl<F> LineEditor for F
where
    F: Fn(&str, &Terminal) -> io::Result<Option<Vec<u8>>> + Send + Sync,
{
    fn read_line(&self, prompt: &str, terminal: &Terminal) -> io::Result<Option<Vec<u8>>> {
        self(prompt, terminal)
    }
}

static EDITOR: OnceLock<Box<dyn LineEditor>> = OnceLock::new();

/// Edit prompts on terminals with `editor` from now on. Only the first
/// editor installed in a process is used; returns whether it was this one.
pub fn install_line_editor(editor: impl LineEditor + 'static) -> bool {
    EDITOR.set(Box::new(editor)).is_ok()
}

/// One line; `None` at end of input. Ctrl-C and other interrupting signals
/// surface as `io::ErrorKind::Interrupted`.
///
/// `prompt` is the rendered prompt.
pub(super) fn read_line(
    out: &mut dyn Write,
    prompt: &str,
    terminal: &Terminal,
) -> io::Result<Option<String>> {
    out.flush()?;
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        out.write_all(prompt.as_bytes())?;
        out.flush()?;
        return read_unedited();
    }
    let Some(editor) = EDITOR.get() else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "prompting on a terminal needs a line editor; none was installed",
        ));
    };
    let line = editor.read_line(prompt, terminal)?;
    Ok(line.map(|line| String::from_utf8_lossy(&line).into_owned()))
}

/// The next line as typed; `None` at end of input.
fn read_unedited() -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    if io::stdin().lock().read_until(b'\n', &mut bytes)? == 0 {
        return Ok(None);
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}
