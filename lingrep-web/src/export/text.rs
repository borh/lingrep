use std::borrow::Cow;

pub(crate) const TRUNCATION_MARKER: &str = "…[truncated]";

pub(super) fn split_utf16(text: &str, mut units: usize) -> (&str, &str) {
    if text.len() > units {
        for (index, ch) in text.char_indices() {
            let Some(remaining) = units.checked_sub(ch.len_utf16()) else {
                return text.split_at(index);
            };
            units = remaining;
        }
    }
    (text, "")
}

fn split_chars(text: &str, limit: usize) -> (&str, &str) {
    if text.len() <= limit {
        return (text, "");
    }
    let end = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(i, _)| i);
    text.split_at(end)
}

/// Truncate `text` to at most `limit` characters. When truncation happens and
/// `limit` leaves room for the marker, the returned value ends with
/// `TRUNCATION_MARKER` and is still ≤ `limit` characters; if `limit` is smaller
/// than the marker, the value is a bare `limit`-char prefix.
pub(super) fn truncate_cell<'a>(text: impl Into<Cow<'a, str>>, limit: usize) -> String {
    truncate(text.into(), limit, split_chars)
}

pub(super) fn truncate_excel<'a>(text: impl Into<Cow<'a, str>>, units: usize) -> String {
    truncate(text.into(), units, split_utf16)
}

fn truncate(text: Cow<'_, str>, limit: usize, split: fn(&str, usize) -> (&str, &str)) -> String {
    let (prefix, rest) = split(&text, limit);
    if rest.is_empty() {
        return text.into_owned();
    }
    let Some(keep) = limit.checked_sub(TRUNCATION_MARKER.chars().count()) else {
        return prefix.to_owned();
    };
    let mut out = split(prefix, keep).0.to_owned();
    out.push_str(TRUNCATION_MARKER);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_text_is_unchanged() {
        assert_eq!(truncate_cell("abc", 10), "abc");
    }
    #[test]
    fn truncated_value_is_at_most_limit_chars_including_marker() {
        let out = truncate_cell("あ".repeat(100), 20);
        assert!(out.chars().count() <= 20, "len {}", out.chars().count());
        assert!(out.ends_with(TRUNCATION_MARKER));
    }
    #[test]
    fn limit_smaller_than_marker_truncates_without_marker() {
        let out = truncate_cell("あ".repeat(100), 3);
        assert_eq!(out.chars().count(), 3);
        assert!(!out.ends_with(TRUNCATION_MARKER));
    }
}
