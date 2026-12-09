//! termina's key and pointer events as crossterm's: the app keeps
//! crossterm's typed API.
use crossterm::event::{
    Event as C, KeyCode as CK, KeyEvent as CE, KeyEventKind as CKind, KeyEventState as CState,
    KeyModifiers as CM, MediaKeyCode as CMedia, ModifierKeyCode as CMod, MouseButton as CButton,
    MouseEvent as CMouse, MouseEventKind as CMKind,
};
use termina::Event as T;
use termina::event::{
    KeyCode as K, KeyEventKind as Kind, KeyEventState as State, MediaKeyCode as Media,
    ModifierKeyCode as Mod, Modifiers as M, MouseButton as Button, MouseEventKind as MKind,
};

macro_rules! same {
    ($value:expr, $from:ident => $to:ident: $($v:ident)*) => {
        match $value { $($from::$v => $to::$v,)* }
    };
}

fn flags<A: Copy, B: Copy + std::ops::BitOrAssign>(
    from: impl Fn(A) -> bool,
    pairs: &[(A, B)],
    mut to: B,
) -> B {
    for &(a, b) in pairs {
        if from(a) {
            to |= b;
        }
    }
    to
}

pub(super) fn convert(event: T) -> Option<C> {
    Some(match event {
        T::Key(key) => {
            macro_rules! codes {
                ($($v:ident)*) => {
                    match key.code {
                        $(K::$v => CK::$v,)*
                        K::Char(c) => CK::Char(c),
                        K::Function(n) => CK::F(n),
                        K::Escape => CK::Esc,
                        K::Media(m) => CK::Media(same!(m, Media => CMedia:
                            Play Pause PlayPause Reverse Stop FastForward Rewind TrackNext
                            TrackPrevious Record LowerVolume RaiseVolume MuteVolume)),
                        K::Modifier(m) => CK::Modifier(same!(m, Mod => CMod:
                            LeftShift LeftControl LeftAlt LeftSuper LeftHyper LeftMeta
                            RightShift RightControl RightAlt RightSuper RightHyper RightMeta
                            IsoLevel3Shift IsoLevel5Shift)),
                    }
                };
            }
            let code = codes!(Enter Backspace Tab Left Right Up Down Home End BackTab PageUp
                PageDown Insert Delete KeypadBegin CapsLock ScrollLock NumLock PrintScreen
                Pause Menu Null);
            let modifiers = flags(
                |m| key.modifiers.contains(m),
                &[
                    (M::SHIFT, CM::SHIFT),
                    (M::ALT, CM::ALT),
                    (M::CONTROL, CM::CONTROL),
                    (M::SUPER, CM::SUPER),
                    (M::HYPER, CM::HYPER),
                    (M::META, CM::META),
                ],
                CM::NONE,
            );
            let state = flags(
                |s| key.state.contains(s),
                &[
                    (State::KEYPAD, CState::KEYPAD),
                    (State::CAPS_LOCK, CState::CAPS_LOCK),
                    (State::NUM_LOCK, CState::NUM_LOCK),
                ],
                CState::NONE,
            );
            let kind = same!(key.kind, Kind => CKind: Press Release Repeat);
            C::Key(CE::new_with_kind_and_state(code, modifiers, kind, state))
        }
        // A pointer report stays a pointer event, never a key.
        T::Mouse(mouse) => {
            let button = |b| same!(b, Button => CButton: Left Right Middle);
            C::Mouse(CMouse {
                kind: match mouse.kind {
                    MKind::Down(b) => CMKind::Down(button(b)),
                    MKind::Up(b) => CMKind::Up(button(b)),
                    MKind::Drag(b) => CMKind::Drag(button(b)),
                    MKind::Moved => CMKind::Moved,
                    MKind::ScrollDown => CMKind::ScrollDown,
                    MKind::ScrollUp => CMKind::ScrollUp,
                    MKind::ScrollLeft => CMKind::ScrollLeft,
                    MKind::ScrollRight => CMKind::ScrollRight,
                },
                column: mouse.column,
                row: mouse.row,
                modifiers: flags(
                    |m| mouse.modifiers.contains(m),
                    &[
                        (M::SHIFT, CM::SHIFT),
                        (M::ALT, CM::ALT),
                        (M::CONTROL, CM::CONTROL),
                    ],
                    CM::NONE,
                ),
            })
        }
        T::FocusIn => C::FocusGained,
        T::FocusOut => C::FocusLost,
        // Paste is framed before termina, which never sees a canonical start;
        // nothing is ever asked of the terminal, so a reply-shaped sequence
        // is not app input.
        T::Paste(_) | T::WindowResized(_) | T::Csi(_) | T::Osc(_) | T::Dcs(_) => {
            return None;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: CK, m: CM) -> C {
        C::Key(CE::new(code, m))
    }

    /// Expectations from crossterm 0.29's own unix parser and its tests.
    #[test]
    fn matches_crossterm_parse() {
        let a = CM::ALT;
        let s = CM::SHIFT;
        let c = CM::CONTROL;
        let n = CM::NONE;
        let table: Vec<(&[u8], C)> = vec![
            (b"\x1bc", key(CK::Char('c'), a)),
            (b"\x1bH", key(CK::Char('H'), a | s)),
            (b"\x1b\x14", key(CK::Char('t'), a | c)),
            (b"\x1b\x1b", key(CK::Esc, n)),
            (b"\x1b\r", key(CK::Enter, a)),
            (b"\x1b[2D", key(CK::Left, s)),
            ("Ž".as_bytes(), key(CK::Char('Ž'), s)),
            ("é".as_bytes(), key(CK::Char('é'), n)),
            ("日".as_bytes(), key(CK::Char('日'), n)),
            ("🦀".as_bytes(), key(CK::Char('🦀'), n)),
            (b"c", key(CK::Char('c'), n)),
            (b"C", key(CK::Char('C'), s)),
            (b"\x1b[Z", key(CK::BackTab, s)),
            (b"\x1b[A", key(CK::Up, n)),
            (b"\x1b[1;2A", key(CK::Up, s)),
            (b"\x1b[1;5C", key(CK::Right, c)),
            (b"\x1b[1;3D", key(CK::Left, a)),
            (b"\x1bOP", key(CK::F(1), n)),
            (b"\x1b[15~", key(CK::F(5), n)),
            (b"\x1b[3~", key(CK::Delete, n)),
            (b"\x1b[3;5~", key(CK::Delete, c)),
            (b"\x1b[5~", key(CK::PageUp, n)),
            (b"\x1b[6~", key(CK::PageDown, n)),
            (b"\x1b[H", key(CK::Home, n)),
            (b"\x1b[F", key(CK::End, n)),
            (b"\x1b[2~", key(CK::Insert, n)),
            (b"\x1b[20~", key(CK::F(9), n)),
            (b"\r", key(CK::Enter, n)),
            (b"\n", key(CK::Char('j'), c)),
            (b"\t", key(CK::Tab, n)),
            (b"\x7f", key(CK::Backspace, n)),
            (b"\x08", key(CK::Char('h'), c)),
            (b"\x01", key(CK::Char('a'), c)),
            (b"\x1c", key(CK::Char('4'), c)),
            (b"\x00", key(CK::Char(' '), c)),
            (b"\x1b[57:40;4u", key(CK::Char('('), a)),
            (
                b"\x1b[6;5:3~",
                C::Key(CE::new_with_kind(CK::PageDown, c, CKind::Release)),
            ),
        ];
        for (bytes, want) in &table {
            let mut p = termina::Parser::default();
            p.parse(bytes, false);
            let got: Vec<_> = std::iter::from_fn(|| p.pop()).filter_map(convert).collect();
            assert_eq!(got, std::slice::from_ref(want), "{bytes:?}");
        }
    }
}
