//! Single-line editing. Cursor and selection endpoints are UTF-8 boundaries.
use crate::{formatting::printable, tui::layout::Input};
use crossterm::event::{KeyCode, KeyModifiers};
use std::ops::Range;

#[derive(Default)]
pub(crate) struct Edit {
    value: String,
    anchor: usize,
    cursor: usize,
}

impl Edit {
    pub fn new(value: &str) -> Self {
        let value = safe_line(value);
        Self {
            anchor: value.len(),
            cursor: value.len(),
            value,
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn set(&mut self, value: &str) {
        *self = Self::new(value);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.value.len();
    }

    pub fn view(&self, placeholder: &'static str, invalid: bool) -> Input<'_> {
        let selection = self.selection();
        Input {
            value: &self.value,
            placeholder,
            cursor: self.cursor,
            invalid,
            selection: (!selection.is_empty()).then_some((selection.start, selection.end)),
        }
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    fn move_to(&mut self, target: usize, select: bool) {
        self.cursor = target;
        if !select {
            self.anchor = target;
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        let cursor = range.start + text.len();
        let changed = self.value[range.clone()] != *text;
        if changed {
            self.value.replace_range(range, text);
        }
        self.move_to(cursor, false);
        changed
    }

    fn char_left(&self) -> usize {
        self.value[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(pos, _)| pos)
    }

    fn char_right(&self) -> usize {
        self.cursor
            + self.value[self.cursor..]
                .chars()
                .next()
                .map_or(0, char::len_utf8)
    }

    fn word_starts(s: &str) -> impl Iterator<Item = usize> + '_ {
        let mut prior_is_word = true;
        // Match Textual's boundary before a word, excluding the start of the slice.
        s.char_indices().filter_map(move |(i, c)| {
            let is_word = c.is_alphanumeric() || c == '_';
            let start = is_word && !prior_is_word;
            prior_is_word = is_word;
            start.then_some(i)
        })
    }

    fn word_left(&self) -> usize {
        Self::word_starts(&self.value[..self.cursor])
            .last()
            .unwrap_or(0)
    }

    fn word_right(&self) -> usize {
        // Textual seeks a separator followed by the next word.
        Self::word_starts(&self.value[self.cursor..])
            .next()
            .map_or(self.value.len(), |i| self.cursor + i)
    }

    pub fn insert(&mut self, text: &str) -> bool {
        self.replace(self.selection(), text)
    }

    pub fn paste(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        // Like the oracle's single-line input, only paste the first line.
        let line = text
            .split([
                '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
                '\u{2029}',
            ])
            .next()
            .unwrap_or_default();
        self.insert(&safe_line(line))
    }

    /// A logical key (see [`crate::tui::controls::logical_key`]) through
    /// Textual `Input`'s bindings, matched exactly: an unbound chord such
    /// as Shift+Delete or Ctrl+Shift+K does nothing, and only an unmodified
    /// printable character (a legacy uppercase one included) is text.
    /// Returns whether the value changed.
    pub fn key(&mut self, code: KeyCode, mods: KeyModifiers, clipboard: &mut String) -> bool {
        use KeyCode::*;
        const NONE: KeyModifiers = KeyModifiers::NONE;
        const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
        const CTRL: KeyModifiers = KeyModifiers::CONTROL;
        const CTRL_SHIFT: KeyModifiers = CTRL.union(SHIFT);
        const SUPER: KeyModifiers = KeyModifiers::SUPER;
        let range = self.selection();
        // The deletions act on the selection when there is one.
        let delete = |this: &mut Self, span: Range<usize>| {
            this.replace(
                if range.is_empty() {
                    span
                } else {
                    range.clone()
                },
                "",
            )
        };
        let target = match (code, mods) {
            (Char(c), NONE) if printable(c) => return self.insert(c.encode_utf8(&mut [0; 4])),
            (Left, NONE) if !range.is_empty() => range.start,
            (Right, NONE) if !range.is_empty() => range.end,
            (Left, NONE | SHIFT) => self.char_left(),
            (Right, NONE | SHIFT) => self.char_right(),
            (Left, CTRL | CTRL_SHIFT) => self.word_left(),
            (Right, CTRL | CTRL_SHIFT) => self.word_right(),
            (Home, NONE | SHIFT) | (Char('a'), CTRL) => 0,
            (End, NONE | SHIFT) | (Char('e'), CTRL) => self.value.len(),
            (Char('a'), CTRL_SHIFT) => {
                self.select_all();
                return false;
            }
            (Backspace, NONE) => return delete(self, self.char_left()..self.cursor),
            (Delete, NONE) | (Char('d'), CTRL) => {
                return delete(self, self.cursor..self.char_right());
            }
            (Char('w'), CTRL) => return delete(self, self.word_left()..self.cursor),
            (Char('u'), CTRL) => return delete(self, 0..self.cursor),
            (Char('f'), CTRL) => return delete(self, self.cursor..self.word_right()),
            (Char('k'), CTRL) => return delete(self, self.cursor..self.value.len()),
            (Char('x'), CTRL) => {
                self.value[range.clone()].clone_into(clipboard);
                return self.replace(range, "");
            }
            (Char('c'), CTRL | SUPER) => {
                if !range.is_empty() {
                    self.value[range].clone_into(clipboard);
                }
                return false;
            }
            (Char('v'), CTRL) => return self.insert(&safe_line(clipboard)),
            _ => return false,
        };
        let select = mods.contains(SHIFT);
        if select && matches!(code, Home | End) {
            self.anchor = self.cursor;
        }
        self.move_to(target, select);
        false
    }
}

fn safe_line(text: &str) -> String {
    text.chars()
        .map(|c| if printable(c) { c } else { ' ' })
        .collect()
}
