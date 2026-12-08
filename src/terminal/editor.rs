//! Line editing for the selection and confirmation prompts.
//!
//! The caller prints the prompt; editing happens after it, redrawing only
//! what changed. On terminals without cursor addressing (`TERM=dumb`, or
//! escapes switched off) the cursor moves with backspaces and reprinted
//! characters alone, as libedit does there; otherwise input that wraps is
//! followed across rows with relative cursor movement.
//!
//! Bytes read past the end of a line stay queued for the next prompt, so
//! answers typed ahead are kept. History lasts for the session.

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use super::char_cells;

/// Where the input starts on screen and how the cursor may move.
#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    /// Column at which input begins, after the prompt.
    pub origin: usize,
    pub width: usize,
    /// Cursor movement escapes are available.
    pub addressable: bool,
}

#[derive(Default)]
pub(super) struct LineEditor {
    history: Vec<String>,
    queued: VecDeque<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Insert(char),
    Enter,
    Interrupt,
    EndOfInput,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    Older,
    Newer,
    KillToEnd,
    KillToStart,
    KillWord,
    Ignored,
}

impl LineEditor {
    /// One line from the terminal on standard input; `None` at end of input,
    /// `ErrorKind::Interrupted` on Ctrl-C.
    pub fn read_line(&mut self, out: &mut dyn Write, layout: Layout) -> io::Result<Option<String>> {
        out.flush()?;
        let Some(_raw) = raw::Mode::enable()? else {
            return self.read_unedited();
        };
        let mut line = Line {
            out,
            layout,
            chars: Vec::new(),
            cursor: 0,
            shown: Vec::new(),
            shown_cursor: 0,
        };
        // `recalled == history.len()` is the line being typed, kept in `draft`.
        let mut recalled = self.history.len();
        let mut draft = Vec::new();
        loop {
            match self.key()? {
                Key::Insert(c) => {
                    line.chars.insert(line.cursor, c);
                    line.cursor += 1;
                }
                Key::Enter => {
                    line.cursor = line.chars.len();
                    line.refresh()?;
                    line.out.write_all(b"\n")?;
                    line.out.flush()?;
                    let answer: String = line.chars.iter().collect();
                    if !answer.is_empty() && self.history.last() != Some(&answer) {
                        self.history.push(answer.clone());
                    }
                    return Ok(Some(answer));
                }
                Key::Interrupt => {
                    line.cursor = line.chars.len();
                    line.refresh()?;
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
                }
                Key::EndOfInput if line.chars.is_empty() => return Ok(None),
                Key::EndOfInput | Key::Delete => {
                    if line.cursor < line.chars.len() {
                        line.chars.remove(line.cursor);
                    }
                }
                Key::Backspace => {
                    if line.cursor > 0 {
                        line.cursor -= 1;
                        line.chars.remove(line.cursor);
                    }
                }
                Key::Left => line.cursor = line.cursor.saturating_sub(1),
                Key::Right => line.cursor = (line.cursor + 1).min(line.chars.len()),
                Key::Home => line.cursor = 0,
                Key::End => line.cursor = line.chars.len(),
                key @ (Key::Older | Key::Newer) => {
                    let target = if key == Key::Older {
                        recalled.checked_sub(1)
                    } else {
                        Some(recalled + 1).filter(|&next| next <= self.history.len())
                    };
                    let Some(target) = target else { continue };
                    if recalled == self.history.len() {
                        draft = line.chars.clone();
                    }
                    recalled = target;
                    line.chars = match self.history.get(recalled) {
                        Some(entry) => entry.chars().collect(),
                        None => draft.clone(),
                    };
                    line.cursor = line.chars.len();
                }
                Key::KillToEnd => line.chars.truncate(line.cursor),
                Key::KillToStart => {
                    line.chars.drain(..line.cursor);
                    line.cursor = 0;
                }
                Key::KillWord => {
                    let mut start = line.cursor;
                    while start > 0 && line.chars[start - 1].is_whitespace() {
                        start -= 1;
                    }
                    while start > 0 && !line.chars[start - 1].is_whitespace() {
                        start -= 1;
                    }
                    line.chars.drain(start..line.cursor);
                    line.cursor = start;
                }
                Key::Ignored => continue,
            }
            line.refresh()?;
        }
    }

    /// Without a terminal to edit on, take the next line as typed.
    fn read_unedited(&mut self) -> io::Result<Option<String>> {
        let mut bytes = Vec::new();
        loop {
            match self.byte()? {
                None if bytes.is_empty() => return Ok(None),
                None | Some(b'\n') => break,
                Some(byte) => bytes.push(byte),
            }
        }
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// The next input byte, reading more only once the queue is empty.
    fn byte(&mut self) -> io::Result<Option<u8>> {
        if self.queued.is_empty() {
            let mut chunk = [0; 1024];
            let read = loop {
                match io::stdin().lock().read(&mut chunk) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    result => break result?,
                }
            };
            self.queued.extend(&chunk[..read]);
        }
        Ok(self.queued.pop_front())
    }

    fn key(&mut self) -> io::Result<Key> {
        let Some(byte) = self.byte()? else {
            return Ok(Key::EndOfInput);
        };
        Ok(match byte {
            b'\r' | b'\n' => Key::Enter,
            0x03 => Key::Interrupt,
            0x04 => Key::EndOfInput,
            0x7f | 0x08 => Key::Backspace,
            0x01 => Key::Home,
            0x05 => Key::End,
            0x02 => Key::Left,
            0x06 => Key::Right,
            0x10 => Key::Older,
            0x0e => Key::Newer,
            0x0b => Key::KillToEnd,
            0x15 => Key::KillToStart,
            0x17 => Key::KillWord,
            0x1b => self.escape()?,
            0x00..=0x1f => Key::Ignored,
            lead => self.character(lead)?,
        })
    }

    /// CSI (`ESC [ params final`) and SS3 (`ESC O final`) key sequences.
    fn escape(&mut self) -> io::Result<Key> {
        let (params, last) = match self.byte()? {
            Some(b'[') => {
                let mut params = Vec::new();
                loop {
                    match self.byte()? {
                        Some(byte @ 0x40..=0x7e) => break (params, byte),
                        Some(byte) => params.push(byte),
                        None => return Ok(Key::Ignored),
                    }
                }
            }
            Some(b'O') => match self.byte()? {
                Some(byte) => (Vec::new(), byte),
                None => return Ok(Key::Ignored),
            },
            _ => return Ok(Key::Ignored),
        };
        Ok(match (params.as_slice(), last) {
            (_, b'A') => Key::Older,
            (_, b'B') => Key::Newer,
            (_, b'C') => Key::Right,
            (_, b'D') => Key::Left,
            (_, b'H') | (b"1" | b"7", b'~') => Key::Home,
            (_, b'F') | (b"4" | b"8", b'~') => Key::End,
            (b"3", b'~') => Key::Delete,
            _ => Key::Ignored,
        })
    }

    /// A UTF-8 character starting with `lead`; malformed input is skipped.
    fn character(&mut self, lead: u8) -> io::Result<Key> {
        let length = match lead {
            0x20..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => return Ok(Key::Ignored),
        };
        let mut bytes = vec![lead];
        while bytes.len() < length {
            match self.queued.front() {
                Some(&next) if next & 0xc0 == 0x80 => {
                    self.queued.pop_front();
                    bytes.push(next);
                }
                Some(_) => return Ok(Key::Ignored),
                None => match self.byte()? {
                    Some(next) if next & 0xc0 == 0x80 => bytes.push(next),
                    Some(next) => {
                        self.queued.push_front(next);
                        return Ok(Key::Ignored);
                    }
                    None => return Ok(Key::Ignored),
                },
            }
        }
        Ok(std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.chars().next())
            .filter(|c| !c.is_control())
            .map_or(Key::Ignored, Key::Insert))
    }
}

/// The line being edited and what the screen currently shows of it.
struct Line<'a> {
    out: &'a mut dyn Write,
    layout: Layout,
    chars: Vec<char>,
    cursor: usize,
    shown: Vec<char>,
    shown_cursor: usize,
}

fn cells(chars: &[char]) -> usize {
    chars.iter().map(|&c| char_cells(c)).sum()
}

impl Line<'_> {
    /// Redraw from the first changed character and put the cursor back.
    fn refresh(&mut self) -> io::Result<()> {
        let mut bytes = Vec::new();
        let same = self
            .shown
            .iter()
            .zip(&self.chars)
            .take_while(|(shown, new)| shown == new)
            .count();
        let at = cells(&self.shown[..self.shown_cursor]);
        let first_change = cells(&self.chars[..same]);
        if self.shown_cursor > same {
            self.move_back(&mut bytes, at, first_change);
        } else {
            self.print(&mut bytes, &self.chars[self.shown_cursor..same], at);
        }
        let end = cells(&self.chars);
        self.print(&mut bytes, &self.chars[same..], first_change);
        let shown_end = cells(&self.shown);
        if shown_end > end {
            if self.layout.addressable {
                bytes.extend_from_slice(b"\x1b[J");
            } else {
                let excess = shown_end - end;
                bytes.extend(std::iter::repeat_n(b' ', excess));
                bytes.extend(std::iter::repeat_n(b'\x08', excess));
            }
        }
        self.move_back(&mut bytes, end, cells(&self.chars[..self.cursor]));
        self.shown.clone_from(&self.chars);
        self.shown_cursor = self.cursor;
        self.out.write_all(&bytes)?;
        self.out.flush()
    }

    /// Print `chars` from input offset `from`. Where printing ends exactly at
    /// the right margin the terminal defers the wrap, so take it now to keep
    /// the cursor where the layout expects.
    fn print(&self, bytes: &mut Vec<u8>, chars: &[char], from: usize) {
        if chars.is_empty() {
            return;
        }
        bytes.extend(chars.iter().collect::<String>().as_bytes());
        let Layout { origin, width, .. } = self.layout;
        if self.layout.addressable
            && width > 0
            && (origin + from + cells(chars)).is_multiple_of(width)
        {
            bytes.extend_from_slice(b"\r\n");
        }
    }

    /// Move the cursor left from input offset `from` to `to`.
    fn move_back(&self, bytes: &mut Vec<u8>, from: usize, to: usize) {
        let Layout {
            origin,
            width,
            addressable,
        } = self.layout;
        if to >= from {
            return;
        }
        let (from_row, to_row) = ((origin + from) / width.max(1), (origin + to) / width.max(1));
        if !addressable || from_row == to_row {
            bytes.extend(std::iter::repeat_n(b'\x08', from - to));
            return;
        }
        bytes.extend(format!("\x1b[{}A\r", from_row - to_row).as_bytes());
        let column = (origin + to) % width;
        if column > 0 {
            bytes.extend(format!("\x1b[{column}C").as_bytes());
        }
    }
}

/// Non-canonical, unechoed input on the terminal for the life of a `Mode`.
#[cfg(unix)]
mod raw {
    use nix::sys::termios::{
        InputFlags, LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcgetattr, tcsetattr,
    };
    use std::io;

    pub struct Mode(Termios);

    impl Mode {
        /// `None` when standard input is not a terminal.
        pub fn enable() -> io::Result<Option<Self>> {
            let Ok(original) = tcgetattr(io::stdin()) else {
                return Ok(None);
            };
            let mut raw = original.clone();
            raw.local_flags.remove(
                LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG | LocalFlags::IEXTEN,
            );
            raw.input_flags.remove(InputFlags::ICRNL | InputFlags::IXON);
            raw.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
            raw.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
            // TCSANOW keeps input typed before the prompt appeared.
            tcsetattr(io::stdin(), SetArg::TCSANOW, &raw).map_err(io::Error::from)?;
            Ok(Some(Self(original)))
        }
    }

    impl Drop for Mode {
        fn drop(&mut self) {
            let _ = tcsetattr(io::stdin(), SetArg::TCSANOW, &self.0);
        }
    }
}

#[cfg(not(unix))]
mod raw {
    use std::io;

    pub struct Mode;

    impl Mode {
        pub fn enable() -> io::Result<Option<Self>> {
            Ok(None)
        }
    }
}
