//! Terminal input bytes as the app's crossterm events.
//!
//! The paste framer owns bracketed pastes: only the literal start and end
//! markers delimit one, its payload never reaches the key parser, and a
//! proper prefix of the start marker (a lone ESC included) is held until
//! the next byte, never resolved by a timer. termina parses the ordinary
//! bytes the framer passes on. Nothing in the fullscreen interface asks the
//! terminal anything, so a reply-shaped sequence is dropped, never a key.
mod convert;
mod frame;

pub use frame::Held;

use convert::convert;
use crossterm::event::Event;
use frame::{Framer, Segment};

const ESC: u8 = 0x1b;

/// The fullscreen interface's single input decoder.
#[derive(Default)]
pub struct Decoder {
    framer: Framer,
    ordinary: termina::Parser,
}

impl Decoder {
    /// Decode `bytes`, appending complete events to `out`.
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<Event>) {
        let mut segments = Vec::new();
        self.framer.push(bytes, &mut segments);
        for segment in segments {
            match segment {
                Segment::Ordinary(bytes) => {
                    // The framer holds every ESC until the next byte, so an
                    // ESC followed by ESC is a complete Esc key: end the
                    // parse there, whether the next ESC came in this read
                    // (inside the segment) or is held for a later one (at
                    // its end). Never pair it with that ESC (termina reads
                    // `ESC ESC` as one Esc), so reads split anywhere agree.
                    let mut from = 0;
                    for i in 0..bytes.len() {
                        if bytes[i] == ESC && bytes.get(i + 1).is_none_or(|&b| b == ESC) {
                            self.ordinary.parse(&bytes[from..=i], false);
                            from = i + 1;
                        }
                    }
                    self.ordinary.parse(&bytes[from..], true);
                    self.drain(out);
                }
                Segment::Paste(payload) => {
                    // The canonical start ended any ordinary sequence before
                    // it: finish what is complete, drop what is not.
                    self.ordinary.parse(&[], false);
                    self.drain(out);
                    self.forget_ordinary();
                    out.push(Event::Paste(String::from_utf8_lossy(&payload).into_owned()));
                }
            }
        }
    }

    /// What is held back from the app until more input arrives.
    pub fn held(&self) -> Held {
        self.framer.held()
    }

    /// The longest read that cannot extend past a paste's closing marker:
    /// a read of at most this many bytes ends at that marker at the latest,
    /// so the events before it can be acted on while everything after it is
    /// still unread.
    pub fn read_cap(&self) -> usize {
        self.framer.read_cap()
    }

    /// Drop an unfinished ordinary key sequence (never paste data): when the
    /// terminal is handed over, its remainder belongs to the next reader.
    pub fn forget_ordinary(&mut self) {
        self.ordinary = termina::Parser::default();
    }

    fn drain(&mut self, out: &mut Vec<Event>) {
        while let Some(event) = self.ordinary.pop() {
            debug_assert!(
                !matches!(event, termina::Event::Paste(_)),
                "termina framed a paste"
            );
            out.extend(convert(event));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::dialogs::plain;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as M};
    use frame::{START, tests::CORPUS};

    fn whole(stream: &[u8]) -> Vec<Event> {
        let mut decoder = Decoder::default();
        let mut out = Vec::new();
        decoder.push(stream, &mut out);
        out
    }

    fn key(code: KeyCode, m: M) -> Event {
        Event::Key(KeyEvent::new(code, m))
    }

    #[test]
    fn agrees_with_termina_alone_on_canonical_input() {
        let canonical: &[&[u8]] = &[
            b"\x1b[200~hello\x1b[201~",
            b"ab\x1b[Ac\x1b[200~p\r\nq\x1b[201~z\x1b[B",
            b"\x1b[200~a\x1b[Ab\x1b]0;t\x07c\x1b[0201~d\x1b[201;~e\x1bP1\x1b\\g\x1b[?201~h\x1b[201~k",
            "x\x1b[200~ünïcødé 🦀\x1b[201~é\x1b[Z".as_bytes(),
            b"\x1b[200~\x1b[201~q",
            b"\x1b[20~\x1b[2~\x1b[1;5C\x1b[27u\x1b[103;5u",
        ];
        for stream in canonical {
            let mut p = termina::Parser::default();
            p.parse(stream, true);
            let alone: Vec<_> = std::iter::from_fn(|| p.pop())
                .filter_map(|e| match e {
                    termina::Event::Paste(s) => Some(Event::Paste(s)),
                    e => convert(e),
                })
                .collect();
            assert_eq!(whole(stream), alone, "{stream:?}");
        }
    }

    #[test]
    fn events_do_not_depend_on_how_reads_split_the_input() {
        for stream in CORPUS {
            let want = whole(stream);
            for cut in 0..=stream.len() {
                for cut2 in cut..=stream.len() {
                    let mut decoder = Decoder::default();
                    let mut out = Vec::new();
                    decoder.push(&stream[..cut], &mut out);
                    decoder.push(&stream[cut..cut2], &mut out);
                    decoder.push(&stream[cut2..], &mut out);
                    assert_eq!(out, want, "{stream:?} cut {cut} {cut2}");
                }
            }
        }
    }

    /// Every 1..5-byte paste-start prefix, a lone ESC included, stays held
    /// with no event however long nothing follows; completing it yields
    /// exactly one paste and no key.
    #[test]
    fn start_prefixes_never_resolve_alone() {
        for k in 1..=5 {
            let mut decoder = Decoder::default();
            let mut out = Vec::new();
            decoder.push(&START[..k], &mut out);
            decoder.push(b"", &mut out);
            assert!(out.is_empty(), "k={k}: {out:?}");
            assert_eq!(decoder.held(), Held::Start(k));
            decoder.push(&START[k..], &mut out);
            decoder.push(b"abc\x1b[201~", &mut out);
            assert_eq!(out, [Event::Paste("abc".into())], "k={k}");
        }
    }

    /// What keys after a raw ESC become, the explicit kitty Esc, and Ctrl+G.
    #[test]
    fn escape_and_ctrl_g_sequences() {
        let (a, c, n) = (M::ALT, M::CONTROL, M::NONE);
        let table: Vec<(&[u8], Vec<Event>, Held)> = vec![
            (b"\x1b", vec![], Held::Start(1)),
            (b"\x1b\x1b", vec![key(KeyCode::Esc, n)], Held::Start(1)),
            (
                b"\x1b\x1b\x1b",
                vec![key(KeyCode::Esc, n), key(KeyCode::Esc, n)],
                Held::Start(1),
            ),
            (
                b"\x1b\x1b[A",
                vec![key(KeyCode::Esc, n), key(KeyCode::Up, n)],
                Held::Nothing,
            ),
            (
                b"\x1b\x1bx",
                vec![key(KeyCode::Esc, n), key(KeyCode::Char('x'), a)],
                Held::Nothing,
            ),
            (b"\x1bx", vec![key(KeyCode::Char('x'), a)], Held::Nothing),
            (
                b"\x1b\x07",
                vec![key(KeyCode::Char('g'), a | c)],
                Held::Nothing,
            ),
            (b"\x07", vec![key(KeyCode::Char('g'), c)], Held::Nothing),
            (
                b"\x07\x07",
                vec![key(KeyCode::Char('g'), c), key(KeyCode::Char('g'), c)],
                Held::Nothing,
            ),
            (
                b"\x07\x1b",
                vec![key(KeyCode::Char('g'), c)],
                Held::Start(1),
            ),
            (b"\x1b[", vec![], Held::Start(2)),
            (b"\x1b[A", vec![key(KeyCode::Up, n)], Held::Nothing),
            (b"\x1b[27u", vec![key(KeyCode::Esc, n)], Held::Nothing),
            (
                b"\x1b[103;5u",
                vec![key(KeyCode::Char('g'), c)],
                Held::Nothing,
            ),
            (
                b"\x1b[120;3u",
                vec![key(KeyCode::Char('x'), a)],
                Held::Nothing,
            ),
            // Replies to queries never asked are not keys.
            (b"\x1b[?1u\x1b[?62;22c", vec![], Held::Nothing),
        ];
        for (bytes, want, held) in table {
            let mut decoder = Decoder::default();
            let mut out = Vec::new();
            decoder.push(bytes, &mut out);
            assert_eq!((out, decoder.held()), (want, held), "{bytes:?}");
        }
    }

    /// The dialogs' plain-key matcher on `y` in the forms terminals send: a
    /// shifted or otherwise modified `y` never answers a confirmation.
    #[test]
    fn only_an_unmodified_y_is_plain_y() {
        let table: &[(&[u8], bool)] = &[
            (b"y", true),
            (b"Y", false),
            (b"\x1by", false),
            (b"\x1bY", false),
            (b"\x19", false),
            (b"\x1b[121u", true),
            (b"\x1b[121;1u", true),
            (b"\x1b[121;2u", false),
            (b"\x1b[121:89;2u", false),
            (b"\x1b[121:89:121;2u", false),
            (b"\x1b[89;2u", false),
            (b"\x1b[121;3u", false),
            (b"\x1b[121;4u", false),
            (b"\x1b[121;5u", false),
            (b"\x1b[121;9u", false),
            (b"\x1b[121;65u", true),
            (b"\x1b[121;66u", false),
            (b"\x1b[121;1:3u", false),
            (b"\x1b[121;2:3u", false),
            (b"\x1b[27;2;121~", false),
            (b"\x1b[27;2;89~", false),
        ];
        for (bytes, want) in table {
            let events = whole(bytes);
            assert!(events.len() <= 1, "{bytes:?}: {events:?}");
            let got = events
                .iter()
                .any(|e| matches!(e, Event::Key(k) if plain(k) == Some(KeyCode::Char('y'))));
            assert_eq!(got, *want, "{bytes:?}: {events:?}");
        }
    }

    /// SGR (1006) pointer reports are pointer events with zero-based cells,
    /// never keys; inside a paste they are text.
    #[test]
    fn sgr_pointer_reports_are_pointer_events() {
        use crossterm::event::{
            MouseButton::{Left, Right},
            MouseEvent, MouseEventKind as K,
        };
        let at = |kind, column, row, modifiers| {
            Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers,
            })
        };
        assert_eq!(
            whole(
                b"\x1b[<0;31;6M\x1b[<32;156;11M\x1b[<0;156;11m\x1b[<35;3;4M\x1b[<65;3;4M\
                  \x1b[<64;156;4M\x1b[<2;3;4M\x1b[<69;3;4M"
            ),
            [
                at(K::Down(Left), 30, 5, M::NONE),
                at(K::Drag(Left), 155, 10, M::NONE),
                at(K::Up(Left), 155, 10, M::NONE),
                at(K::Moved, 2, 3, M::NONE),
                at(K::ScrollDown, 2, 3, M::NONE),
                at(K::ScrollUp, 155, 3, M::NONE),
                at(K::Down(Right), 2, 3, M::NONE),
                at(K::ScrollDown, 2, 3, M::SHIFT),
            ]
        );
        assert_eq!(
            whole(b"\x1b[200~\x1b[<0;1;1M\x1b[201~y"),
            [
                Event::Paste("\x1b[<0;1;1M".into()),
                key(KeyCode::Char('y'), M::NONE)
            ]
        );
    }

    #[test]
    fn large_pastes_decode_in_one_event() {
        let mut stream = START.to_vec();
        stream.extend(std::iter::repeat_n(b'x', 4 << 20));
        stream.extend(b"\x1b[201~k");
        let mut decoder = Decoder::default();
        let mut out = Vec::new();
        for chunk in stream.chunks(4096) {
            decoder.push(chunk, &mut out);
        }
        assert_eq!(out.len(), 2);
        assert!(matches!(&out[0], Event::Paste(p) if p.len() == 4 << 20));
    }
}
