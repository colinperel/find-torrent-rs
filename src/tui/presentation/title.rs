//! Fit release names without losing the tokens that distinguish them.

use super::{BOLD, TuiWidth, shown_quality};
use crate::{
    formatting::{cell_len, ellipsize, ellipsize_middle, terminal_text},
    titles::{
        QualityLabels, QualitySpans, QualityToken, kind_marker, leading_kind_token, parsed_title,
        quality_labels, quality_tokens, spans_from_tokens,
    },
};
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use regex::Regex;
use std::sync::LazyLock;

const SEP: [char; 4] = [' ', '.', '-', '_'];
const OPEN: [char; 3] = ['(', '[', '{'];
const CLOSE: [char; 3] = [')', ']', '}'];

fn title_source(raw: &str, tokens: &[QualityToken]) -> (String, bool) {
    let bounded = parsed_title(raw);
    if bounded.len() == raw.len() {
        return (terminal_text(raw), false);
    }
    let spans = spans_from_tokens(bounded, tokens);
    let head = spans
        .iter()
        .rev()
        .nth(1)
        .map_or("", |&(_, end)| &bounded[..end]);
    (terminal_text(head), true)
}

/// Display data only. Elision offsets index sanitized text, not the raw
/// release name used for ranking and identity.
#[derive(Debug)]
pub struct AnalyzedTitle {
    text: String,
    capped: bool,
    spans: QualitySpans,
    marker: String,
    balanced: bool,
    pub(in crate::tui) resolution: Option<String>,
}

impl AnalyzedTitle {
    fn new(raw: &str) -> Self {
        Self::from_spans(raw, QualitySpans::parse(raw), &quality_labels(raw))
    }

    pub(in crate::tui) fn from_spans(
        raw: &str,
        spans: QualitySpans,
        labels: &QualityLabels,
    ) -> Self {
        let resolution = resolution_label(raw, labels, &spans.tokens);
        let (text, capped) = title_source(raw, &spans.tokens);
        let spans = if text == raw {
            spans
        } else {
            QualitySpans::parse(&text)
        };
        Self {
            text,
            capped,
            spans,
            marker: kind_marker(raw, false),
            balanced: balanced(raw),
            resolution,
        }
    }
}

pub fn shared_title_prefix<'a>(titles: impl IntoIterator<Item = &'a str>) -> String {
    let titles: Vec<_> = titles.into_iter().map(AnalyzedTitle::new).collect();
    AnalyzedTitle::shared_prefix(&titles)
}

impl AnalyzedTitle {
    fn shared_prefix<'a>(titles: impl IntoIterator<Item = &'a Self>) -> String {
        let titles: Vec<_> = titles.into_iter().collect();
        let [first, rest @ ..] = titles.as_slice() else {
            return String::new();
        };
        if rest.is_empty() {
            return String::new();
        }
        let mut shared = first.text.as_str();
        for title in rest {
            let count: usize = shared
                .chars()
                .zip(title.text.chars())
                .take_while(|(a, b)| a == b)
                .map(|(c, _)| c.len_utf8())
                .sum();
            shared = &shared[..count];
            if shared.is_empty() {
                return String::new();
            }
        }
        // A quality token that straddles the shared prefix must remain whole.
        let quality_start = titles
            .iter()
            .filter_map(|title| title.spans.first_match)
            .min()
            .unwrap_or(shared.len());
        // The earliest pattern matched on another row can only cut inside the
        // common prefix if it is also a UTF-8 boundary on the first row.
        let head = &shared[..quality_start.min(shared.len())];
        let Some(cut) = head.rfind(SEP) else {
            return String::new();
        };
        let prefix = &shared[..cut + 1];
        if cell_len(prefix.trim()) < 8
            || titles.iter().any(|title| {
                let rest = title.text[prefix.len()..].trim();
                rest.is_empty() || shared.contains(rest)
            })
        {
            return String::new();
        }
        prefix.to_owned()
    }
}

fn resolution_label(
    title: &str,
    labels: &QualityLabels,
    tokens: &[QualityToken],
) -> Option<String> {
    if labels.get("source") == Some(&"CAM/TS") {
        return Some("CAM".to_owned());
    }
    match *labels.get("resolution")? {
        "SD" => tokens
            .iter()
            .find(|token| token.label == "SD")
            .map(|token| title[token.start..token.end].to_lowercase()),
        label => Some(label.to_owned()),
    }
}

fn group_start(title: &str, tokens: &[QualityToken]) -> usize {
    static GROUP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"-(?:\[[^\]]*\]|[A-Za-z0-9]+)$").expect("static group pattern")
    });
    GROUP.find(title).map_or(title.len(), |group| {
        let start = group.start();
        if tokens
            .iter()
            .any(|token| token.start < start && start < token.end)
        {
            title.len()
        } else {
            start
        }
    })
}

fn title_spans(title: &str, tokens: &[QualityToken]) -> Vec<(usize, usize)> {
    let group = group_start(title, tokens);
    let mut spans = spans_from_tokens(title, tokens);
    spans.retain(|&(_, end)| end <= group);
    if group < title.len() {
        spans.push((group, title.len()));
    }
    spans
}

fn join_cut(mut left: &str, mut right: &str) -> String {
    loop {
        let head = left.trim_end_matches(SEP);
        let tail = right.trim_start_matches(SEP);
        let opener = head
            .chars()
            .next_back()
            .and_then(|c| OPEN.iter().position(|&open| c == open));
        if let Some(i) = opener
            && (tail.is_empty() || tail.starts_with(CLOSE[i]))
        {
            left = &head[..head.len() - 1];
            right = tail.get(1..).unwrap_or_default();
            continue;
        }
        if head.is_empty() || tail.is_empty() || opener.is_some() || tail.starts_with(CLOSE) {
            return [head, tail].concat();
        }
        let left_gap = &left[head.len()..];
        let right_gap = &right[..right.len() - tail.len()];
        let gap = [left_gap, right_gap].concat();
        let marks = gap.replace(' ', "");
        let separator = match marks.chars().next() {
            None => gap.get(..1).unwrap_or_default().to_owned(),
            Some(mark) if marks.chars().all(|c| c == mark) => format!(
                "{}{mark}{}",
                if gap.starts_with(' ') { " " } else { "" },
                if gap.ends_with(' ') { " " } else { "" }
            ),
            _ if !right_gap.trim().is_empty() => right_gap.to_owned(),
            _ => left_gap.to_owned(),
        };
        return [head, &separator, tail].concat();
    }
}

fn drop_runs(text: &str, mut drops: Vec<(usize, usize, bool)>) -> String {
    if drops.is_empty() {
        return text.to_owned();
    }
    drops.sort_unstable();
    let mut runs: Vec<(usize, usize, bool)> = Vec::new();
    for (start, end, elide) in drops {
        if let Some(last) = runs.last_mut()
            && (start <= last.1 || text[last.1..start].chars().all(|c| SEP.contains(&c)))
        {
            last.1 = last.1.max(end);
            last.2 |= elide;
        } else {
            runs.push((start, end, elide));
        }
    }
    let mut shown = String::new();
    let mut cursor = 0;
    for (i, (mut start, mut end, elide)) in runs.into_iter().enumerate() {
        let before = start > cursor && text[..start].ends_with(SEP);
        let after = text[end..].starts_with(SEP);
        if before {
            start -= 1;
        }
        if after
            && if elide {
                !text[end..].starts_with('-')
            } else {
                !before
            }
        {
            end += 1;
        }
        let piece = &text[cursor..start];
        shown = if i == 0 {
            piece.to_owned()
        } else {
            join_cut(&shown, piece)
        };
        if elide {
            shown = join_cut(&shown, "…");
        }
        cursor = end;
    }
    join_cut(&shown, &text[cursor..])
}

fn unpaired(title: &str) -> Vec<usize> {
    let mut open = Vec::new();
    let mut bad = Vec::new();
    for (i, c) in title.char_indices() {
        if let Some(kind) = OPEN.iter().position(|&bracket| c == bracket) {
            open.push((kind, i));
        } else if let Some(kind) = CLOSE.iter().position(|&bracket| c == bracket) {
            if open.last().is_some_and(|&(last, _)| last == kind) {
                open.pop();
            } else {
                bad.push(i);
            }
        }
    }
    bad.extend(open.into_iter().map(|(_, i)| i));
    bad.sort_unstable();
    bad
}

fn drop_unpaired(text: &str) -> String {
    let indices = unpaired(text);
    let Some(&first) = indices.first() else {
        return text.to_owned();
    };
    let mut shown = text[..first].to_owned();
    let mut end = first + 1;
    let mut has_piece = false;
    for stop in indices.into_iter().skip(1).chain([text.len()]) {
        if stop > end {
            has_piece = true;
            let mut piece = &text[end..stop];
            if shown.is_empty() || shown.ends_with(SEP) || shown.ends_with('…') {
                piece = piece.trim_start_matches(SEP);
            }
            if piece.is_empty() || piece.starts_with('…') {
                shown.truncate(shown.trim_end_matches(SEP).len());
            }
            shown.push_str(piece);
        }
        end = stop + 1;
    }
    if !has_piece {
        shown.truncate(shown.trim_end_matches(SEP).len());
    }
    shown
}

fn remove_literal_ellipses(text: &str) -> String {
    static ELLIPSIS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[ ._\-]*(?:…[ ._\-]*)+").expect("static ellipsis pattern"));
    let mut shown = String::new();
    let mut cursor = 0;
    for mark in ELLIPSIS.find_iter(text) {
        shown.push_str(&text[cursor..mark.start()]);
        if mark.start() > 0 && mark.end() < text.len() {
            shown.push(mark.as_str().chars().find(|&c| c != '…').unwrap_or(' '));
        }
        cursor = mark.end();
    }
    shown.push_str(&text[cursor..]);
    shown
}

fn token_ellipsis(
    text: &str,
    limit: usize,
    spans: &[(usize, usize)],
    quality: &[QualityToken],
) -> Option<String> {
    static YEAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:19|20)\d{2}\b").expect("static year pattern"));
    let year = YEAR.find_iter(text).last().map(|m| m.start());
    let head_tail: Vec<_> = spans
        .iter()
        .map(|&(start, _)| {
            let head = text[..start].trim_end_matches(SEP);
            let tail = &text[start..];
            (head, tail, cell_len(head), cell_len(tail))
        })
        .collect();
    // Prefer shortening long names before the year. With a full title
    // column, keep name + year when the remaining quality tags fit too.
    // Below the title floor (e.g. folded picks), keep the best balanced
    // cut rather than squeezing out the encode suffix for a year.
    let mut best = None;
    for (start, &(_, _, head, _)) in head_tail.iter().enumerate().skip(1) {
        for (end, &(_, _, _, tail)) in head_tail.iter().enumerate().skip(start + 1) {
            let width = head + 1 + tail;
            if width <= limit {
                let cut = spans[start].0..spans[end].0;
                let candidate = (
                    year.is_some_and(|at| spans[end].1 < at),
                    limit >= TuiWidth::TITLE_FLOOR
                        && year.is_some_and(|at| at < cut.start)
                        && !quality.iter().any(|tag| cut.contains(&tag.start)),
                    width,
                    std::cmp::Reverse(head.abs_diff(tail)),
                    start,
                    end,
                );
                best = Some(best.map_or(candidate, |best| candidate.max(best)));
                break;
            }
        }
    }
    best.map(|(.., start, end)| [head_tail[start].0, "…", head_tail[end].1].concat())
}

fn fit_title(
    title: &AnalyzedTitle,
    prefix: &str,
    limit: usize,
    quality: Option<(&QualityLabels, usize)>,
) -> String {
    let text = &title.text;
    let capped = title.capped;
    let body = text.strip_prefix(prefix).unwrap_or(text);
    // A leading field separator looks like a second not-grabbable mark.
    // Keep attached hyphens (including negative numbers and release groups).
    let body = body.strip_prefix("- ").unwrap_or(body);
    let offset = text.len() - body.len();
    let found = &title.spans.tokens;
    let group = group_start(text, found);
    let tokens: Vec<_> = found
        .iter()
        .filter(|token| token.start >= offset && token.end <= group)
        .collect();
    let represented = quality.map(|(labels, width)| shown_quality(labels, width).0);
    let cam = represented.is_none() && title.resolution.as_deref() == Some("CAM");
    let mut drops: Vec<_> = tokens
        .iter()
        .filter(|token| match &represented {
            Some(labels) => labels.iter().any(|&(role, _)| role == token.role),
            None => token.role == "resolution" || (cam && token.label == "CAM/TS"),
        })
        .map(|token| (token.start - offset, token.end - offset, false))
        .collect();
    let mut shown = drop_runs(body, drops.clone());
    if represented.is_none() {
        for role in ["audio", "codec"] {
            if cell_len(&shown) <= limit {
                break;
            }
            drops.extend(
                tokens
                    .iter()
                    .filter(|token| {
                        token.role == role
                            && (token.start == offset
                                || !text[..token.start].ends_with(char::is_alphanumeric))
                            && !text[token.end..].starts_with(char::is_alphanumeric)
                    })
                    .map(|token| (token.start - offset, token.end - offset, true)),
            );
            shown = drop_runs(body, drops.clone());
        }
    }
    let ellipses = |s: &str| s.matches('…').count();
    if !capped && cell_len(&shown) <= limit && ellipses(&shown) <= ellipses(body).max(1) {
        return shown;
    }
    for drop in &mut drops {
        drop.2 = false;
    }
    shown = drop_runs(body, drops);
    if capped || cell_len(&shown) > limit {
        shown = remove_literal_ellipses(&shown);
    }
    if !capped && cell_len(&shown) <= limit {
        return shown;
    }
    // Reuse the sanitized spans unless cuts changed their byte offsets.
    let reparsed;
    let remaining = if shown == *text {
        found
    } else {
        reparsed = quality_tokens(&shown);
        &reparsed
    };
    let words = title_spans(&shown, remaining);
    if !capped && let Some(fitted) = token_ellipsis(&shown, limit, &words, remaining) {
        return fitted;
    }
    for &(_, end) in words.iter().rev() {
        let head = &shown[..end];
        if cell_len(head) < limit {
            return head.to_owned() + "…";
        }
    }
    let head = words
        .first()
        .map_or(shown.as_str(), |&(_, end)| &shown[..end]);
    // A first word that exactly fills the cell still hides the rest of
    // the title. Ellipsizing that word alone would signal no cut at all.
    if capped || cell_len(head) == limit {
        if limit > 1 {
            ellipsize(&(head.to_owned() + "…"), limit)
        } else {
            "…".to_owned()
        }
    } else {
        ellipsize_middle(head, limit)
    }
}

fn balanced(title: &str) -> bool {
    let mut stack = Vec::new();
    for byte in title.bytes() {
        match byte {
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b')' | b']' | b'}' if stack.pop() != Some(byte) => return false,
            _ => {}
        }
    }
    stack.is_empty()
}

fn display_title(
    title: &AnalyzedTitle,
    prefix: &str,
    limit: usize,
    quality: Option<(&QualityLabels, usize)>,
) -> String {
    let mut fitted = fit_title(title, prefix, limit, quality);
    if fitted.bytes().any(|b| b"()[]{}".contains(&b)) && title.balanced {
        fitted = drop_unpaired(&fitted);
    }
    if fitted.is_empty() && limit > 0 {
        fitted.push('…');
    }
    fitted
}

/// `quality_limit` is present only when the aligned Quality column is shown.
/// The caller accounts for the independent group badge and cell gap.
pub fn title_cell(
    title: &str,
    prefix: &str,
    limit: usize,
    style: Style,
    quality_limit: Option<usize>,
    show_kind: bool,
) -> Line<'static> {
    let labels = quality_labels(title);
    let display = AnalyzedTitle::from_spans(title, QualitySpans::parse(title), &labels);
    display.cell(
        prefix,
        limit,
        style,
        quality_limit.map(|width| (&labels, width)),
        show_kind,
    )
}

impl AnalyzedTitle {
    pub(in crate::tui) fn cell(
        &self,
        prefix: &str,
        limit: usize,
        style: Style,
        quality: Option<(&QualityLabels, usize)>,
        show_kind: bool,
    ) -> Line<'static> {
        static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\b(?:web-?dl|webrip|bluray|telesync)\b")
                .expect("static source pattern")
        });
        let marker = if show_kind { self.marker.as_str() } else { "" };
        let mut display = display_title(self, prefix, limit, quality);
        // Ordinary SxxExx and season tokens already identify the row. Only
        // add the compact marker when elision or alternate spelling needs it.
        if !marker.is_empty()
            && !display
                .split(|c| SEP.contains(&c) || OPEN.contains(&c) || CLOSE.contains(&c) || c == '…')
                .any(|word| word.eq_ignore_ascii_case(marker))
            && !leading_kind_token(&display)
                .is_some_and(|token| kind_marker(token, false) == marker)
        {
            let lead = format!("{marker} ");
            display = display_title(
                self,
                prefix,
                limit.saturating_sub(cell_len(&lead)).max(1),
                quality,
            );
            display.insert_str(0, &lead);
        }
        let mut line = Line::default().style(style);
        if quality.is_none()
            && let Some(found) = SOURCE.find(&display)
        {
            line.push_span(display[..found.start()].to_owned());
            line.push_span(Span::styled(
                found.as_str().to_owned(),
                BOLD.fg(Color::Cyan),
            ));
            line.push_span(display[found.end()..].to_owned());
        } else {
            line.push_span(display);
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::{AnalyzedTitle, display_title, drop_unpaired, quality_labels, shared_title_prefix};
    use crate::formatting::cell_len;

    #[test]
    fn cut_brackets_only_trim_a_separator_at_a_gap_without_text() {
        for (title, expected) in [
            ("A)B.(", "AB."),
            ("A.)B.[", "A.B."),
            ("A.)(", "A"),
            ("A.)..(", "A"),
        ] {
            assert_eq!(drop_unpaired(title), expected, "{title}");
        }
    }

    #[test]
    fn analyzed_titles_keep_context_boundaries_and_use_display_offsets_for_cuts() {
        // The contextual CAM match starts at the year, not at the CAM token.
        let cam = AnalyzedTitle::new("Fixture.Movie.2024.CAM-A");
        let hd = AnalyzedTitle::new("Fixture.Movie.2024.1080p-B");
        assert_eq!(AnalyzedTitle::shared_prefix([&cam, &hd]), "Fixture.Movie.");
        // A removed leading control changes the byte offsets, and the raw
        // resolution must still drive the narrow column after normalization.
        let raw = "\u{200b}架空.2024.480p.WEB-DL-GRP";
        let film = AnalyzedTitle::new(raw);
        assert_eq!(film.resolution.as_deref(), Some("480p"));
        assert_eq!(display_title(&film, "", 48, None), "架空.2024.WEB-DL-GRP");
        assert_eq!(
            display_title(&film, "", 48, Some((&quality_labels(raw), 30))),
            "架空.2024-GRP"
        );
    }

    #[test]
    fn a_first_word_filling_the_entire_budget_still_signals_a_missing_suffix() {
        let raw = "SingleWord 2024 1080p-GROUP";
        let title = AnalyzedTitle::new(raw);
        assert_eq!(
            display_title(&title, "", 10, Some((&quality_labels(raw), 30))),
            "SingleWor…"
        );
    }

    #[test]
    fn crowded_titles_keep_the_movie_year_ahead_of_edition_tags() {
        let movie = AnalyzedTitle::new(
            "Movie.Name.2024.(Unrated.Extended.Collectors.Edition).1080p.BluRay-GRP",
        );
        for width in [39, 42, 46, 49, 54] {
            let shown = display_title(&movie, "", width, None);
            assert!(
                shown.starts_with("Movie.Name.2024") && shown.ends_with("BluRay-GRP"),
                "{width}: {shown}"
            );
        }
    }

    #[test]
    fn release_rows_drop_only_whole_metadata_and_keep_identity() {
        for (title, width, quality, expected) in [
            (
                "Alpha.Beta.Gamma.2024.WEB-DL-GRP",
                28,
                None,
                "Alpha…Gamma.2024.WEB-DL-GRP",
            ),
            (
                "Movie.2024.2160p.WEB-DL.DV.P5.HDR10+.HEVC.Atmos-GRP",
                42,
                Some(30),
                "Movie.2024.HEVC.Atmos-GRP",
            ),
            (
                "Movie [(2160p)] 2024 x264-GRP",
                100,
                Some(30),
                "Movie 2024-GRP",
            ),
            (
                "Movie.2019.2160p.BluRay.TrueHD.Atmos.7.1.2ch.HEVC-GRP",
                27,
                None,
                "Movie.2019.BluRay…HEVC-GRP",
            ),
            (
                "Movie.Name.2024.(Unrated.Extended.Collectors.Edition).BluRay-GRP",
                46,
                None,
                "Movie.Name.2024…Collectors.Edition.BluRay-GRP",
            ),
            (
                "Movie.2024.1080p.WEB-DL.x264-[DTS]",
                42,
                Some(30),
                "Movie.2024-[DTS]",
            ),
        ] {
            let labels = quality_labels(title);
            assert_eq!(
                display_title(
                    &AnalyzedTitle::new(title),
                    "",
                    width,
                    quality.map(|width| (&labels, width))
                ),
                expected,
                "{title}"
            );
        }
        let prefix = shared_title_prefix([
            "架空架空架空.Show.2024.H.264-GRP",
            "架空架空架空.Show.2024.H.265-ALT",
        ]);
        assert_eq!(prefix, "架空架空架空.Show.2024.");
        let long = "Movie.DV.".repeat(10_000);
        let fitted = display_title(&AnalyzedTitle::new(&long), "", 40, None);
        assert!(fitted.ends_with('…') && cell_len(&fitted) <= 40);
    }
}
