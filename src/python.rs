//! Python built-in string and integer semantics that parsed input follows.
use crate::titles::decimal_digit;

/// Python's `str.isspace`, which `str.strip` uses.
fn python_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}
pub(crate) fn python_strip(s: &str) -> &str {
    s.trim_matches(python_space)
}
/// Python's `repr` of a string, which escapes nonprintable characters.
pub(crate) fn python_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => out.extend(['\\', c]),
            c if crate::formatting::printable(c) => out.push(c),
            c if u32::from(c) < 0x100 => out.push_str(&format!("\\x{:02x}", u32::from(c))),
            c if u32::from(c) < 0x10000 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push_str(&format!("\\U{:08x}", u32::from(c))),
        }
    }
    out.push(quote);
    out
}
/// `str(int(value))`: Python's canonical decimal spelling of `value`.
///
/// `int` accepts an optional sign and Unicode decimal digits with single `_`
/// separators inside surrounding whitespace. Unlike `str.strip`, `int` keeps
/// U+001C..U+001F, so Rust's `trim` matches it. Like CPython's default
/// `sys.int_info.default_max_str_digits`, more than 4300 digits, leading
/// zeros included, is not an integer.
pub(crate) fn python_int_text(value: &str) -> Option<String> {
    const MAX_STR_DIGITS: usize = 4300;
    let value = value.trim();
    let (negative, digits) = match value.strip_prefix('-') {
        Some(digits) => (true, digits),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let mut ascii = String::new();
    let mut after_digit = false;
    let mut count = 0;
    for c in digits.chars() {
        if c == '_' && after_digit {
            after_digit = false;
            continue;
        }
        let digit = decimal_digit(c)?;
        count += 1;
        if count > MAX_STR_DIGITS {
            return None;
        }
        if digit != 0 || !ascii.is_empty() {
            ascii.extend(char::from_digit(digit, 10));
        }
        after_digit = true;
    }
    if !after_digit {
        return None;
    }
    Some(match (negative, ascii.is_empty()) {
        (_, true) => "0".to_owned(),
        (true, false) => format!("-{ascii}"),
        (false, false) => ascii,
    })
}
/// Python's `int(value)` as its sign (false for zero) and its magnitude,
/// which is None beyond `u64`.
pub(crate) fn python_int(value: &str) -> Option<(bool, Option<u64>)> {
    let text = python_int_text(value)?;
    Some(match text.strip_prefix('-') {
        Some(magnitude) => (true, magnitude.parse().ok()),
        None => (false, text.parse().ok()),
    })
}

#[cfg(test)]
mod tests {
    use super::python_int_text;

    #[test]
    fn int_text_is_python_str_of_int() {
        // Expected values are Python 3.14's str(int(text)).
        let long = format!("-1{}", "0".repeat(4299));
        for (text, expected) in [
            ("-0", Some("0")),
            ("+0_0", Some("0")),
            ("  007 ", Some("7")),
            ("-0012", Some("-12")),
            ("١٢_٣", Some("123")),
            ("\u{3000}-𝟗9\u{85}", Some("-99")),
            ("18446744073709551616", Some("18446744073709551616")),
            (
                "-999999999999999999999999999999",
                Some("-999999999999999999999999999999"),
            ),
            (&long, Some(long.as_str())),
            (&format!("{long}0"), None),
            ("1_", None),
            ("_1", None),
            ("", None),
            ("-", None),
            ("\x1c5", None),
            ("12a", None),
        ] {
            assert_eq!(python_int_text(text).as_deref(), expected, "{text:?}");
        }
    }
}
