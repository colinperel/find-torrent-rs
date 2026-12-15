use icu_casemap::CaseMapper;
use icu_normalizer::ComposingNormalizer;

use super::pattern;

/// Real release names fit comfortably within this bound. Keep the full title
/// for display and the final archive check, but bound all other parsing work.
pub const TITLE_PARSE_CHARS: usize = 512;

/// Borrows the bounded title prefix on a UTF-8 character boundary.
pub fn parsed_title(title: &str) -> &str {
    match title.char_indices().nth(TITLE_PARSE_CHARS) {
        Some((end, _)) => &title[..end],
        None => title,
    }
}

/// Full Unicode casefold of the entire string, without NFC normalization.
pub fn casefold(value: &str) -> String {
    CaseMapper::new().fold_string(value).into_owned()
}

pub(super) fn normalized_name(value: &str) -> String {
    // Fold before composing; folding can itself introduce combining marks.
    ComposingNormalizer::new_nfc()
        .normalize(&CaseMapper::new().fold_string(value))
        .into_owned()
}

pattern!(pub(super) WORD_TOKEN: regex = r"[\pL\pN]+");
pattern!(pub(super) YEAR: fancy_regex = r"(?<![\pL\pN])(?:19|20)[0-9]{2}(?![\pL\pN])");
pattern!(NAME_SEPARATORS: regex = r"[\s._-]+");

pub(super) fn media_name(value: &str) -> String {
    // Keep punctuation unrelated to release-name separators: C++ is not C.
    NAME_SEPARATORS
        .replace_all(&normalized_name(value), " ")
        .trim()
        .to_owned()
}

/// Casefolds and NFC-normalizes the bounded prefix, then returns runs of
/// Unicode letters and numbers in order. Underscores separate tokens.
pub fn title_tokens(value: &str) -> Vec<String> {
    WORD_TOKEN
        .find_iter(&normalized_name(parsed_title(value)))
        .map(|word| word.as_str().to_owned())
        .collect()
}

/// Final archive, disk-image and executable tags recognized by [`archive_token`].
pub const ARCHIVE_TOKENS: [&str; 5] = ["iso", "7z", "rar", "zip", "exe"];

pub(super) fn title_whitespace(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// Detects an archive tag at the actual end of the title, even beyond the
/// parse prefix. Only the last whole token counts; whitespace, dots, dashes
/// and brackets delimit it, but underscores do not.
pub fn archive_token(title: &str) -> Option<&'static str> {
    let last = title
        .rsplit(|c: char| {
            title_whitespace(c)
                || matches!(c, '.' | '-' | '–' | '—' | '(' | ')' | '[' | ']' | '{' | '}')
        })
        .find(|token| !token.is_empty())?;
    // All possible tags are ASCII and at most three letters. A length guard
    // avoids folding an arbitrary suffix while permitting e.g. long-s in ISO.
    if last.len() > 4 {
        return None;
    }
    let folded = CaseMapper::new().fold_string(last);
    ARCHIVE_TOKENS.into_iter().find(|token| *token == folded)
}
