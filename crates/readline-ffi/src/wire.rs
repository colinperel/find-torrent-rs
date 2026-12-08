//! The messages between a program and its prompt child, over a local
//! socket. Every field is length-prefixed and bounded, so neither side
//! allocates more than the limits below for a malformed or hostile peer.
//!
//! The program writes one [`Request`], then a [`Relay`] byte for each
//! ending signal it receives, when a stop is pending, in answer to each
//! [`Message::Boundary`], and, after each [`Message::Stopping`], once the
//! job continues. The child answers with any number of frame, boundary,
//! and stop notices while the prompt is open, then exactly one final
//! message.

use std::ffi::c_int;
use std::io::{self, Read, Write};

const MAGIC: &[u8; 4] = b"ftp1";
/// Longest prompt, terminal name, history, and answer accepted.
const MAX_PROMPT: usize = 64 * 1024;
const MAX_TERMINAL: usize = 256;
const MAX_HISTORY_ENTRIES: usize = 1000;
const MAX_HISTORY_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_LINE: usize = 1024 * 1024;

/// The program's word to the child after the request, one byte each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Relay {
    /// The job stopped for Ctrl-Z has continued.
    Continue,
    /// The program received this ending signal, or (SIGTSTP) a stop is
    /// pending for it.
    Signal(c_int),
    /// The answer to [`Message::Boundary`]: whether a stop is pending now.
    Boundary(bool),
}

/// The signals a [`Relay`] carries, with their bytes.
const RELAY_SIGNALS: [(u8, c_int); 6] = [
    (b'i', libc::SIGINT),
    (b't', libc::SIGTERM),
    (b'h', libc::SIGHUP),
    (b'q', libc::SIGQUIT),
    (b'a', libc::SIGALRM),
    (b'z', libc::SIGTSTP),
];

impl Relay {
    /// Its byte; `None` for a signal no relay carries.
    pub(crate) fn byte(self) -> Option<u8> {
        match self {
            Self::Continue => Some(b'c'),
            Self::Boundary(true) => Some(b's'),
            Self::Boundary(false) => Some(b'g'),
            Self::Signal(signal) => RELAY_SIGNALS
                .iter()
                .find(|&&(_, s)| s == signal)
                .map(|&(byte, _)| byte),
        }
    }

    pub(crate) fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            b'c' => return Some(Self::Continue),
            b's' => return Some(Self::Boundary(true)),
            b'g' => return Some(Self::Boundary(false)),
            _ => {}
        }
        RELAY_SIGNALS
            .iter()
            .find(|&&(b, _)| b == byte)
            .map(|&(_, signal)| Self::Signal(signal))
    }
}

const PASTE: u8 = 1;
const FRAME_OPEN: u8 = 2;

/// What one prompt needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub prompt: Vec<u8>,
    /// Terminal type for cursor movement; `None` for a dumb terminal.
    pub terminal: Option<String>,
    /// Ask the terminal to mark pastes.
    pub paste: bool,
    /// An earlier prompt ended inside a paste whose end has not been read.
    pub frame_open: bool,
    /// Oldest first.
    pub history: Vec<Vec<u8>>,
}

impl Request {
    /// The encoded request, keeping only the newest history that fits.
    pub(crate) fn encode(&self) -> io::Result<Vec<u8>> {
        let terminal = self.terminal.as_deref().unwrap_or("").as_bytes();
        if self.prompt.len() > MAX_PROMPT || terminal.len() > MAX_TERMINAL {
            return Err(invalid("prompt or terminal name too long"));
        }
        let mut kept = 0;
        let mut bytes = 0;
        for entry in self.history.iter().rev() {
            if kept == MAX_HISTORY_ENTRIES || bytes + entry.len() > MAX_HISTORY_BYTES {
                break;
            }
            kept += 1;
            bytes += entry.len();
        }
        let history = &self.history[self.history.len() - kept..];
        let mut out = Vec::with_capacity(32 + self.prompt.len() + bytes + 4 * kept);
        out.extend_from_slice(MAGIC);
        let flags =
            if self.paste { PASTE } else { 0 } | if self.frame_open { FRAME_OPEN } else { 0 };
        out.push(flags);
        put(&mut out, terminal);
        put(&mut out, &self.prompt);
        out.extend_from_slice(&count(kept).to_le_bytes());
        for entry in history {
            put(&mut out, entry);
        }
        Ok(out)
    }

    pub(crate) fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut magic = [0; 4];
        input.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(invalid("not a prompt request"));
        }
        let mut flags = [0; 1];
        input.read_exact(&mut flags)?;
        let terminal = take(input, MAX_TERMINAL)?;
        let terminal = String::from_utf8(terminal).map_err(|_| invalid("terminal name"))?;
        let prompt = take(input, MAX_PROMPT)?;
        let entries = number(input)?;
        if entries > MAX_HISTORY_ENTRIES {
            return Err(invalid("history too long"));
        }
        let mut history = Vec::with_capacity(entries);
        let mut budget = MAX_HISTORY_BYTES;
        for _ in 0..entries {
            let entry = take(input, budget)?;
            budget -= entry.len();
            history.push(entry);
        }
        Ok(Self {
            prompt,
            terminal: (!terminal.is_empty()).then_some(terminal),
            paste: flags[0] & PASTE != 0,
            frame_open: flags[0] & FRAME_OPEN != 0,
            history,
        })
    }
}

/// A message from the child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Message {
    /// A paste began; its end has not been read yet.
    FrameOpened,
    FrameClosed,
    /// Ctrl-Z: the terminal is restored; stop the job, then send
    /// [`Relay::Continue`].
    Stopping,
    /// A paste's end was just read: is a stop pending? The child waits for
    /// [`Relay::Boundary`] before reading on.
    Boundary,
    /// Final: the accepted line, after the terminal was restored and all
    /// output was written.
    Line(Vec<u8>),
    /// Final: end of input.
    EndOfInput,
    /// Final: Readline accepted a line that Enter typed after the paste did
    /// not submit; it is withheld.
    Refused,
    /// Final: writing to the terminal failed, so the answer is withheld.
    OutputFailed,
    /// Final: the line exceeded [`MAX_LINE`].
    TooLong,
    /// Final: the Readline loaded at run time is not a supported version.
    Unsupported(u32),
}

impl Message {
    pub(crate) fn write(&self, output: &mut impl Write) -> io::Result<()> {
        let mut out = Vec::new();
        match self {
            Self::FrameOpened => out.push(b'O'),
            Self::FrameClosed => out.push(b'C'),
            Self::Stopping => out.push(b'S'),
            Self::Boundary => out.push(b'B'),
            Self::Line(line) => {
                out.push(b'L');
                put(&mut out, line);
            }
            Self::EndOfInput => out.push(b'E'),
            Self::Refused => out.push(b'R'),
            Self::OutputFailed => out.push(b'W'),
            Self::TooLong => out.push(b'T'),
            Self::Unsupported(version) => {
                out.push(b'U');
                out.extend_from_slice(&version.to_le_bytes());
            }
        }
        output.write_all(&out)
    }

    /// The next message; `None` when the child closed the socket first.
    pub(crate) fn read(input: &mut impl Read) -> io::Result<Option<Self>> {
        let mut tag = [0; 1];
        loop {
            match input.read(&mut tag) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Some(match tag[0] {
            b'O' => Self::FrameOpened,
            b'C' => Self::FrameClosed,
            b'S' => Self::Stopping,
            b'B' => Self::Boundary,
            b'L' => Self::Line(take(input, MAX_LINE)?),
            b'E' => Self::EndOfInput,
            b'R' => Self::Refused,
            b'W' => Self::OutputFailed,
            b'T' => Self::TooLong,
            b'U' => {
                let mut version = [0; 4];
                input.read_exact(&mut version)?;
                Self::Unsupported(u32::from_le_bytes(version))
            }
            _ => return Err(invalid("unknown message from the prompt")),
        }))
    }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

fn count(n: usize) -> u32 {
    // Every length written is bounded far below `u32::MAX` above.
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&count(bytes.len()).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn number(input: &mut impl Read) -> io::Result<usize> {
    let mut raw = [0; 4];
    input.read_exact(&mut raw)?;
    usize::try_from(u32::from_le_bytes(raw)).map_err(|_| invalid("length"))
}

/// A length-prefixed field of at most `limit` bytes, read without
/// allocating more than its actual length.
fn take(input: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let len = number(input)?;
    if len > limit {
        return Err(invalid("field too long"));
    }
    let mut bytes = Vec::new();
    input
        .take(u64::try_from(len).map_err(|_| invalid("length"))?)
        .read_to_end(&mut bytes)?;
    if bytes.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Request {
        Request {
            prompt: b"\x01\x1b[1m\x02Select\x01\x1b[0m\x02: ".to_vec(),
            terminal: Some("xterm-256color".to_owned()),
            paste: true,
            frame_open: false,
            history: vec![b"1-3".to_vec(), "é".as_bytes().to_vec()],
        }
    }

    #[test]
    fn requests_round_trip() {
        for request in [
            sample(),
            Request {
                terminal: None,
                paste: false,
                frame_open: true,
                history: Vec::new(),
                ..sample()
            },
        ] {
            let bytes = request.encode().unwrap();
            assert_eq!(Request::read(&mut bytes.as_slice()).unwrap(), request);
        }
    }

    #[test]
    fn long_history_keeps_the_newest_entries_that_fit() {
        let history: Vec<Vec<u8>> = (0..MAX_HISTORY_ENTRIES + 5)
            .map(|n| n.to_string().into_bytes())
            .collect();
        let request = Request {
            history: history.clone(),
            ..sample()
        };
        let read = Request::read(&mut request.encode().unwrap().as_slice()).unwrap();
        assert_eq!(read.history, history[5..]);

        let big = vec![b'x'; MAX_HISTORY_BYTES / 2 + 1];
        let request = Request {
            history: vec![b"old".to_vec(), big.clone(), big.clone()],
            ..sample()
        };
        let read = Request::read(&mut request.encode().unwrap().as_slice()).unwrap();
        assert_eq!(read.history, [big]);
    }

    #[test]
    fn messages_round_trip() {
        let messages = [
            Message::FrameOpened,
            Message::FrameClosed,
            Message::Stopping,
            Message::Boundary,
            Message::Line(b"1,\n3".to_vec()),
            Message::Line(Vec::new()),
            Message::EndOfInput,
            Message::Refused,
            Message::OutputFailed,
            Message::TooLong,
            Message::Unsupported(0x0703),
        ];
        let mut bytes = Vec::new();
        for message in &messages {
            message.write(&mut bytes).unwrap();
        }
        let mut input = bytes.as_slice();
        for message in &messages {
            assert_eq!(Message::read(&mut input).unwrap().as_ref(), Some(message));
        }
        assert_eq!(Message::read(&mut input).unwrap(), None);
    }

    #[test]
    fn relays_round_trip() {
        let mut relays = vec![
            Relay::Continue,
            Relay::Boundary(true),
            Relay::Boundary(false),
        ];
        relays.extend(
            RELAY_SIGNALS
                .iter()
                .map(|&(_, signal)| Relay::Signal(signal)),
        );
        for relay in relays {
            assert_eq!(Relay::from_byte(relay.byte().unwrap()), Some(relay));
        }
        assert_eq!(Relay::Signal(libc::SIGWINCH).byte(), None);
        assert_eq!(Relay::from_byte(b'?'), None);
    }

    #[test]
    fn oversized_and_truncated_fields_are_errors() {
        let mut bytes = vec![b'L'];
        bytes.extend_from_slice(&u32::try_from(MAX_LINE + 1).unwrap().to_le_bytes());
        assert!(Message::read(&mut bytes.as_slice()).is_err());
        let mut bytes = vec![b'L'];
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.extend_from_slice(b"12");
        assert!(Message::read(&mut bytes.as_slice()).is_err());
        assert!(Request::read(&mut &b"nope"[..]).is_err());
        let mut bytes = sample().encode().unwrap();
        bytes.truncate(bytes.len() - 1);
        assert!(Request::read(&mut bytes.as_slice()).is_err());
    }
}
