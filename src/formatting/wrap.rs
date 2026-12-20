//! Line breaking by terminal cells, shared by the CLI renderer and the TUI.
//!
//! Provenance: a Rust port written from the source of Rich 14.3.4
//! (<https://github.com/Textualize/rich>), Copyright (c) 2020 Will McGugan,
//! MIT License; see `third_party/licenses/rich-MIT.txt`. Ported: `_wrap.py`
//! (`words`, `divide_line`) and `cells.py` (`chop_cells`, and the crop of
//! `set_cell_size` / `_split_text`). [`content_lines`] follows Textual 7.5's
//! `Content.wrap` (<https://github.com/Textualize/textual>), Copyright (c)
//! 2021 Will McGugan, MIT License (`third_party/licenses/textual-MIT.txt`),
//! which wraps with those Rich functions.
//! Changes from the original: translated to Rust over `char` slices with the
//! shared versioned cell widths, explicit signed arithmetic, and left-aligned
//! folding only.

use std::ops::Range;

use super::{cell_spans, measure_cells};

/// Rich's `divide_line`: character offsets at which to break `chars` so each
/// line fits `width`.
pub(crate) fn divide_line(chars: &[char], width: isize, fold: bool) -> Vec<usize> {
    let mut breaks = Vec::new();
    let mut offset: isize = 0;
    let mut position = 0;
    let cells = |s: &[char]| measure_cells(s.iter().copied()) as isize;
    while position < chars.len() {
        let mut start = position;
        let mut end = position;
        while end < chars.len() && chars[end].is_whitespace() {
            end += 1;
        }
        if end == chars.len() {
            break;
        }
        while end < chars.len() && !chars[end].is_whitespace() {
            end += 1;
        }
        let stem = end;
        while end < chars.len() && chars[end].is_whitespace() {
            end += 1;
        }
        position = end;
        let word = &chars[start..end];
        let word_length = cells(&chars[start..stem]);
        if width - offset >= word_length {
            offset += cells(word);
        } else if word_length > width {
            if fold {
                let folded = chop_cells(word, width.max(1) as usize);
                let last = folded.len().saturating_sub(1);
                for (index, line) in folded.iter().enumerate() {
                    if start > 0 {
                        breaks.push(start);
                    }
                    if index == last {
                        offset = cells(line);
                    } else {
                        start += line.len();
                    }
                }
            } else {
                if start > 0 {
                    breaks.push(start);
                }
                offset = cells(word);
            }
        } else if offset > 0 && start > 0 {
            breaks.push(start);
            offset = cells(word);
        }
    }
    breaks
}

fn chop_cells(word: &[char], width: usize) -> Vec<&[char]> {
    let mut lines = Vec::new();
    let (mut start, mut used) = (0, 0);
    let mut index = 0;
    for (end, cells) in cell_spans(word.iter().copied()) {
        if used + cells > width {
            lines.push(&word[start..index]);
            start = index;
            used = 0;
        }
        used += cells;
        index = end;
    }
    if used != 0 {
        lines.push(&word[start..]);
    }
    lines
}

/// Rich's crop to at most `total` cells by whole graphemes (a joined emoji or
/// a VS16 cluster is never split): the characters kept, and the cells of a
/// straddling wide grapheme that become spaces.
pub(crate) fn crop_cells(chars: &[char], total: usize) -> (usize, usize) {
    let (mut used, mut end) = (0, 0);
    for (next, cells) in cell_spans(chars.iter().copied()) {
        if used + cells > total {
            return (end, total - used);
        }
        used += cells;
        end = next;
    }
    (end, 0)
}

/// Textual's `Content.wrap(width)` (fold overflow, left aligned): each line
/// as a character range of `chars` plus the spaces that replace a wide
/// grapheme straddling the edge. Paragraphs split at `\n`; a line ends at
/// whitespace (Rich's `divide_line`), a word wider than the line folds by
/// cells, and every line but a paragraph's last loses its trailing
/// whitespace.
pub(crate) fn content_lines(chars: &[char], width: usize) -> Vec<(Range<usize>, usize)> {
    let width = width.max(1);
    let limit = isize::try_from(width).unwrap_or(isize::MAX);
    let mut lines = Vec::new();
    let mut origin = 0;
    for paragraph in chars.split(|&c| c == '\n') {
        let breaks = divide_line(paragraph, limit, true);
        let count = breaks.len() + 1;
        let starts = std::iter::once(0).chain(breaks.iter().copied());
        let ends = breaks
            .iter()
            .copied()
            .chain(std::iter::once(paragraph.len()));
        for (index, (start, mut end)) in starts.zip(ends).enumerate() {
            if index + 1 < count {
                while end > start && paragraph[end - 1].is_whitespace() {
                    end -= 1;
                }
            }
            // `Content.truncate`: Rich's `set_cell_size` when over the width.
            let (kept, pad) = crop_cells(&paragraph[start..end], width);
            lines.push((origin + start..origin + start + kept, pad));
        }
        origin += paragraph.len() + 1;
    }
    lines
}
