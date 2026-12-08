//! Bracketed-paste framing, observed on the bytes Readline reads.
//!
//! This is independent of Readline's own state: whatever key map, mode,
//! or pending command Readline is in, every byte it consumes passes through
//! here first. A frame opens at a start marker and closes at the terminal's
//! literal end delimiter. Readline may hand back an answer only when the
//! last byte it read was Enter (CR or LF) typed outside any frame, so an
//! answer is always submitted by a key after the whole paste, never by a
//! pasted byte. A job stopped after a paste was read forfeits the answer:
//! what was pasted before the stop never becomes one after it.

use vte::{Params, Parser, Perform};

const START: &[u8; 6] = b"\x1b[200~";
const END: &[u8; 6] = b"\x1b[201~";

/// Bracketed-paste state for the bytes read so far.
pub(crate) struct Frames {
    parser: Parser,
    /// The last six bytes, oldest first.
    recent: [u8; 6],
    open: bool,
    /// The last byte was Enter, read while no frame was open.
    submit: bool,
    /// A frame was open at some point of this prompt.
    pasted: bool,
    /// The job stopped after a paste: no line may be answered.
    forfeited: bool,
}

impl Frames {
    /// Start inside a frame when an earlier prompt ended inside one.
    pub(crate) fn new(open: bool) -> Self {
        Self {
            parser: Parser::new(),
            recent: [0; 6],
            open,
            submit: false,
            pasted: open,
            forfeited: false,
        }
    }

    /// Account for one byte about to be handed to Readline. Returns whether
    /// a frame opened or closed with it.
    ///
    /// A frame opens at any start marker the terminal parser recognizes
    /// (`CSI 200 ~`, however its parameter is spelled) or at the literal
    /// `ESC [ 2 0 0 ~`. It closes only where the parser sees `CSI 201 ~`
    /// *and* the bytes are exactly `ESC [ 2 0 1 ~`, the only end Readline
    /// itself accepts. Any disagreement keeps the frame open.
    pub(crate) fn feed(&mut self, byte: u8) -> bool {
        let was_open = self.open;
        self.recent.rotate_left(1);
        self.recent[5] = byte;
        let mut markers = Markers::default();
        self.parser.advance(&mut markers, &[byte]);
        if !self.open {
            self.open = markers.start || &self.recent == START;
        } else if markers.end && &self.recent == END {
            self.open = false;
        }
        self.submit = matches!(byte, b'\r' | b'\n') && !was_open && !self.open;
        self.pasted |= self.open;
        was_open != self.open
    }

    /// The job stopped. If a paste was read before, the line now holds
    /// pasted text the user cannot see being kept across the stop, so no
    /// line this prompt accepts is answered.
    pub(crate) fn stopped(&mut self) {
        self.forfeited |= self.pasted;
    }

    pub(crate) fn open(&self) -> bool {
        self.open
    }

    /// Readline may return the line it accepted: the last byte it read was
    /// Enter, typed after every paste had ended.
    pub(crate) fn permits_line(&self) -> bool {
        !self.open && self.submit && !self.forfeited
    }
}

#[derive(Default)]
struct Markers {
    start: bool,
    end: bool,
}

impl Perform for Markers {
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if action != '~' || ignore || !intermediates.is_empty() || params.len() != 1 {
            return;
        }
        match params.iter().next() {
            Some([200]) => self.start = true,
            Some([201]) => self.end = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fed(open: bool, bytes: &[u8]) -> Frames {
        let mut frames = Frames::new(open);
        for &byte in bytes {
            frames.feed(byte);
        }
        frames
    }

    #[test]
    fn typed_enter_submits() {
        assert!(fed(false, b"12\r").permits_line());
        assert!(fed(false, b"12\n").permits_line());
        assert!(fed(false, b"\x1b[D\x1b[3~\r").permits_line());
    }

    #[test]
    fn only_enter_submits() {
        assert!(!fed(false, b"").permits_line());
        assert!(!fed(false, b"12").permits_line());
        // Ctrl-O (operate-and-get-next) also accepts in Readline.
        assert!(!fed(false, b"12\x0f").permits_line());
    }

    #[test]
    fn enter_after_a_whole_paste_submits() {
        let frames = fed(false, b"\x1b[200~1\ry\r\x1b[201~\r");
        assert!(frames.permits_line());
        let frames = fed(false, b"\x1b[200~1\x1b[201~x\x7f\r");
        assert!(frames.permits_line());
    }

    #[test]
    fn pasted_bytes_never_submit() {
        for prefix in [&b"\x1b[200~"[..], b"\x1b[200~1", b"\x16\x1b[200~1"] {
            let mut frames = fed(false, prefix);
            frames.feed(b'\r');
            assert!(frames.open());
            assert!(!frames.permits_line(), "{prefix:?}");
        }
        // The end delimiter itself is not Enter.
        let frames = fed(false, b"\x1b[200~1\r\x1b[201~");
        assert!(!frames.permits_line());
    }

    #[test]
    fn a_paste_split_across_reads_is_one_frame() {
        let mut frames = Frames::new(false);
        let mut changes = 0;
        for &byte in b"\x1b[20" {
            changes += usize::from(frames.feed(byte));
        }
        assert!(!frames.open());
        for &byte in b"0~1\ry\r\x1b[2" {
            changes += usize::from(frames.feed(byte));
        }
        assert!(frames.open() && !frames.permits_line());
        for &byte in b"01~\r" {
            changes += usize::from(frames.feed(byte));
        }
        assert!(frames.permits_line());
        assert_eq!(changes, 2);
    }

    #[test]
    fn only_the_literal_end_delimiter_closes_a_frame() {
        for end in [
            &b"\x1b[0201~"[..],
            b"\x1b[201;~",
            b"\x1b[2\x0101~",
            b"\x1b[?201~",
            b"\x9b201~",
        ] {
            let mut bytes = b"\x1b[200~1".to_vec();
            bytes.extend_from_slice(end);
            bytes.push(b'\r');
            let frames = fed(false, &bytes);
            assert!(frames.open(), "{end:?}");
            assert!(!frames.permits_line(), "{end:?}");
        }
    }

    #[test]
    fn any_spelling_of_the_start_marker_opens_a_frame() {
        for start in [&b"\x1b[200~"[..], b"\x1b[0200~", b"\x1b[2\x0100~"] {
            let mut frames = fed(false, start);
            assert!(frames.open(), "{start:?}");
            frames.feed(b'\r');
            assert!(!frames.permits_line());
        }
    }

    #[test]
    fn the_start_marker_is_recognized_after_any_earlier_input() {
        for prefix in [
            &b""[..],
            b"\xc3",
            b"\xe2\x82",
            b"\x1b",
            b"\x1b[",
            b"\x1b[12;",
            b"\x1b]0;title",
            b"\x1bPq",
            b"\x1b_x",
            b"\x1b^x",
            b"\x1bX",
            b"\x9b",
            b"\x18",
            b"\x1bO",
            b"\x1b\x1b",
        ] {
            let mut bytes = prefix.to_vec();
            bytes.extend_from_slice(b"\x1b[200~x");
            assert!(fed(false, &bytes).open(), "{prefix:?}");
            bytes.extend_from_slice(b"\x1b[201~\r");
            assert!(fed(false, &bytes).permits_line(), "{prefix:?}");
        }
    }

    #[test]
    fn a_stop_after_a_paste_forfeits_the_answer() {
        let mut frames = fed(false, b"12");
        frames.stopped();
        frames.feed(b'\r');
        assert!(frames.permits_line(), "typed only");
        for before in [&b"\x1b[200~1\x1b[201~"[..], b"\x1b[200~1\x1b[201~\x15"] {
            let mut frames = fed(false, before);
            frames.stopped();
            for &byte in b"3\r" {
                frames.feed(byte);
            }
            assert!(!frames.permits_line(), "{before:?}");
        }
        let mut frames = fed(true, b"1\x1b[201~");
        frames.stopped();
        frames.feed(b'\r');
        assert!(!frames.permits_line(), "begun inside a paste");
    }

    #[test]
    fn a_frame_left_open_by_an_earlier_prompt_continues() {
        let frames = fed(true, b"y\r");
        assert!(frames.open() && !frames.permits_line());
        assert!(fed(true, b"y\r\x1b[201~\r").permits_line());
    }
}
