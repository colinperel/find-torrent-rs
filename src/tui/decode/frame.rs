//! Canonical literal bracketed-paste framing, ahead of the ordinary parser.
//!
//! Only the exact `ESC [ 2 0 0 ~` opens and `ESC [ 2 0 1 ~` closes a paste:
//! the same literal spelling termina and crossterm frame. Payload bytes never
//! reach the ordinary parser, and a proper prefix of either marker (a lone
//! ESC included) is held until more bytes or end of input: nothing resolves
//! it on idle, a deadline, a stop, or a SIGCONT. Each marker's only ESC is
//! its first byte, so a mismatch restarts the match at that byte (exact
//! single-pattern matching, O(1) per byte).

pub(super) const START: &[u8; 6] = b"\x1b[200~";
pub(super) const END: &[u8; 6] = b"\x1b[201~";
const ESC: u8 = 0x1b;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Segment {
    Ordinary(Vec<u8>),
    Paste(Vec<u8>),
}

/// What the framer is holding back from every consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    Nothing,
    /// A proper prefix of `START`, of this many bytes.
    Start(usize),
    /// An open paste (its payload, and possibly a proper prefix of `END`).
    Paste,
}

#[derive(Default)]
pub(super) struct Framer {
    matched: usize,
    pasting: bool,
    payload: Vec<u8>,
    ordinary: Vec<u8>,
}

impl Framer {
    pub(super) fn push(&mut self, bytes: &[u8], out: &mut Vec<Segment>) {
        for &byte in bytes {
            let marker = if self.pasting { END } else { START };
            if byte == marker[self.matched] {
                self.matched += 1;
                if self.matched == marker.len() {
                    self.matched = 0;
                    if self.pasting {
                        out.push(Segment::Paste(std::mem::take(&mut self.payload)));
                    } else if !self.ordinary.is_empty() {
                        out.push(Segment::Ordinary(std::mem::take(&mut self.ordinary)));
                    }
                    self.pasting = !self.pasting;
                }
                continue;
            }
            let sink = if self.pasting {
                &mut self.payload
            } else {
                &mut self.ordinary
            };
            sink.extend_from_slice(&marker[..self.matched]);
            self.matched = usize::from(byte == ESC);
            if byte != ESC {
                sink.push(byte);
            }
        }
        if !self.ordinary.is_empty() {
            out.push(Segment::Ordinary(std::mem::take(&mut self.ordinary)));
        }
    }

    /// The longest read that cannot extend past a closing marker: the
    /// fewest bytes after which `END` could complete (the rest of `START`
    /// first when outside a paste). A read of this size ends at that `END`
    /// at the latest, so whatever follows it is still unread when the
    /// events before it are dispatched.
    pub(super) fn read_cap(&self) -> usize {
        if self.pasting {
            END.len() - self.matched
        } else {
            START.len() - self.matched + END.len()
        }
    }

    pub(super) fn held(&self) -> Held {
        match (self.pasting, self.matched) {
            (true, _) => Held::Paste,
            (false, 0) => Held::Nothing,
            (false, n) => Held::Start(n),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Non-incremental reference over a whole prefix, by substring search.
    fn reference_held(prefix: &[u8]) -> Held {
        let find = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).position(|w| w == needle);
        let (mut at, mut pasting) = (0, false);
        loop {
            let marker: &[u8] = if pasting { END } else { START };
            match find(&prefix[at..], marker) {
                Some(i) => {
                    at += i + marker.len();
                    pasting = !pasting;
                }
                None if pasting => return Held::Paste,
                None => {
                    let rest = &prefix[at..];
                    return (1..marker.len())
                        .rev()
                        .find(|&k| rest.ends_with(&marker[..k]))
                        .map_or(Held::Nothing, Held::Start);
                }
            }
        }
    }

    pub(in crate::tui::decode) const CORPUS: &[&[u8]] = &[
        b"\x1b[200~hello\x1b[201~",
        b"ab\x1b[Ac\x1b[200~p\r\nq\x1b[201~z\x1b[B",
        b"\x1b[200~a\x1b[Ab\x1b]0;t\x07c\x1b[0201~d\x1b[201;~e\x9b201~f\x1bP1\x1b\\g\x1b[?201~h\x1b\x1b[201~k",
        b"\x1b[0200~x\r\x1b[201~y",
        b"\x1b\x1b[200~x\x1b[201~",
        b"\x1b[200~a\x1b[200~b\x1b[201~c",
        b"\x1b[20~\x1b[2~\x1b[200;\x1b[200x",
        b"q\x1b[20",
        b"q\x1b",
        b"\x1b[200~never closed",
        b"\x1b[200~ends with partial end \x1b[20",
        "\x1b[200~ünïcødé 🦀\x1b[201~é".as_bytes(),
        b"\x1b[200~\x1b[201~\x1b[200~\x1b[201~",
        b"\x1b\x1b\x1b",
        b"\x1b\x1b\x1bx\x1b\x1b[A",
        b"\x1b[\x1b\x1bx",
        b"a\x1b\x1b\x1b[200~p\x1b[201~\x1b",
        b"\x1b[27u\x1b[121;2u\x1b\x07\x07\x1b[?1u\x1b[?62;22c",
        b"\x1b[<0;156;6M\x1b[<32;156;11M\x1b[<0;156;11my\x1b[200~\x1b[<0;1;1M\x1b[201~",
    ];

    /// Reads sized at most `read_cap` never contain a byte after a
    /// completed `END`: whatever the stream and the kernel's read lengths,
    /// a closing marker is always the last byte of its read.
    #[test]
    fn capped_reads_end_at_every_closing_marker() {
        let mut rng = Lcg(5);
        let mut ends = 0;
        let mut streams: Vec<Vec<u8>> = CORPUS.iter().map(|s| s.to_vec()).collect();
        for n in [0, 1, 5, 6, 7, 12, 13, 40] {
            let mut s = b"q".to_vec();
            s.extend_from_slice(START);
            s.extend(std::iter::repeat_n(b'b', n));
            s.extend_from_slice(END);
            s.extend_from_slice(b"zz\n\x1b[200~\x1b[201~x");
            streams.push(s);
        }
        for stream in &streams {
            for trial in 0..300 {
                let mut framer = Framer::default();
                let mut at = 0;
                while at < stream.len() {
                    let cap = framer.read_cap().min(stream.len() - at);
                    let len = if trial == 0 { cap } else { 1 + rng.below(cap) };
                    // byte by byte through a shadow: no paste may close
                    // before the read's last byte
                    for (i, &byte) in stream[at..at + len].iter().enumerate() {
                        let mut out = Vec::new();
                        framer.push(&[byte], &mut out);
                        if out.iter().any(|s| matches!(s, Segment::Paste(_))) {
                            assert_eq!(i + 1, len, "{stream:?}: END inside a read at {at}+{i}");
                            ends += 1;
                        }
                    }
                    at += len;
                }
            }
        }
        assert!(ends > 1000, "{ends}");
    }

    struct Lcg(u64);
    impl Lcg {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n.max(1)
        }
    }

    /// `held` is the hidden unfinished-paste state: it equals the reference
    /// at every byte boundary under every split, and the segments are
    /// split-invariant.
    #[test]
    fn held_matches_reference_under_all_splits() {
        let mut rng = Lcg(11);
        let mut checks = 0;
        for stream in CORPUS {
            let mut whole = Vec::new();
            Framer::default().push(stream, &mut whole);
            for trial in 0..400 {
                let mut framer = Framer::default();
                let mut got = Vec::new();
                let mut at = 0;
                while at < stream.len() {
                    let len = if trial == 0 {
                        1
                    } else {
                        1 + rng.below(stream.len() - at)
                    };
                    framer.push(&stream[at..at + len], &mut got);
                    at += len;
                    assert_eq!(
                        framer.held(),
                        reference_held(&stream[..at]),
                        "{stream:?} at {at}"
                    );
                    checks += 1;
                }
                assert_eq!(merge(got), merge_ref(&whole), "{stream:?}");
            }
        }
        assert!(checks > 10_000, "{checks}");
    }

    fn merge(segments: Vec<Segment>) -> Vec<Segment> {
        let mut out: Vec<Segment> = Vec::new();
        for s in segments {
            match (out.last_mut(), s) {
                (Some(Segment::Ordinary(a)), Segment::Ordinary(b)) => a.extend(b),
                (_, s) => out.push(s),
            }
        }
        out
    }
    fn merge_ref(segments: &[Segment]) -> Vec<Segment> {
        merge(
            segments
                .iter()
                .map(|s| match s {
                    Segment::Ordinary(b) => Segment::Ordinary(b.clone()),
                    Segment::Paste(b) => Segment::Paste(b.clone()),
                })
                .collect(),
        )
    }
}
