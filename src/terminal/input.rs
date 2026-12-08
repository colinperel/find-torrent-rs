//! Line input for the selection and confirmation prompts.
//!
//! On a terminal, GNU Readline edits the line (through the private
//! `readline-ffi` crate): emacs keys, arrows, session history, bracketed
//! paste, and redrawing on resize. Input that is not a terminal is read a
//! line at a time, as Python's `input()` does.

use std::io::{self, BufRead, IsTerminal, Write};

/// Readline settings applied before every prompt, after the user's inputrc.
/// They pin the answers the reference gives for these keys: the terminal's
/// own erase characters are not bound over them, Ctrl-W stops at
/// punctuation, Ctrl-U clears the whole line, Tab inserts itself, and
/// Delete works even without terminal capabilities. The paste-start marker
/// always begins a paste, whatever the inputrc bound it to, so a pasted
/// newline is never Enter.
const BINDINGS: [&str; 6] = [
    "set bind-tty-special-chars off",
    "set disable-completion on",
    r#""\C-w": backward-kill-word"#,
    r#""\C-u": kill-whole-line"#,
    r#""\e[3~": delete-char"#,
    r#""\e[200~": bracketed-paste-begin"#,
];

/// The terminal a prompt edits on.
pub(super) struct Terminal {
    /// Its terminal type (`TERM`), for cursor movement.
    pub name: Option<String>,
    /// It takes escape sequences: they are not turned off and it is not
    /// dumb. Without them, editing moves the cursor with backspaces and
    /// reprinted characters, and the terminal cannot be asked to mark
    /// pastes.
    pub escapes: bool,
}

/// One edited line; `None` at end of input. Ctrl-C and other interrupting
/// signals surface as `io::ErrorKind::Interrupted`.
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
    edit(prompt, terminal)
}

#[cfg(unix)]
fn edit(prompt: &str, terminal: &Terminal) -> io::Result<Option<String>> {
    use readline_ffi::Outcome;

    let mut readline = readline_ffi::lock()?;
    let name = terminal.name.as_deref().filter(|_| terminal.escapes);
    readline.set_terminal(name.unwrap_or("dumb"))?;
    for line in BINDINGS {
        readline.bind(line)?;
    }
    // The terminal marks pastes, so pasted newlines stay in the line until
    // a real Enter, even when the user's inputrc turns this off or the
    // terminal type is unknown to Readline. A terminal without escapes
    // cannot be asked, and its pastes are indistinguishable from typing.
    let paste = if terminal.escapes { "on" } else { "off" };
    readline.bind(&format!("set enable-bracketed-paste {paste}"))?;
    // Turning paste on also turns on region highlighting; keep it off.
    readline.bind("set enable-active-region off")?;
    match readline.read_line(readline_prompt(prompt).as_bytes())? {
        Outcome::Line(line) => {
            readline.add_history(&line);
            Ok(Some(String::from_utf8_lossy(&line).into_owned()))
        }
        Outcome::EndOfInput => Ok(None),
        Outcome::Interrupted => Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted")),
    }
}

#[cfg(not(unix))]
fn edit(prompt: &str, _terminal: &Terminal) -> io::Result<Option<String>> {
    let mut out = io::stdout().lock();
    out.write_all(prompt.as_bytes())?;
    out.flush()?;
    read_unedited()
}

/// Wrap each escape sequence in Readline's `\x01`…`\x02` markers, so the
/// prompt's width counts only visible characters.
fn readline_prompt(prompt: &str) -> String {
    let mut marked = String::with_capacity(prompt.len() + 8);
    let mut in_escape = false;
    for c in prompt.chars() {
        if c == '\x1b' && !in_escape {
            marked.push('\x01');
            in_escape = true;
        }
        marked.push(c);
        // Prompts carry only SGR sequences, which end in `m`.
        if in_escape && c == 'm' {
            marked.push('\x02');
            in_escape = false;
        }
    }
    if in_escape {
        marked.push('\x02');
    }
    marked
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
