use std::ops::Range;

/// Byte ranges of the sentences in `text`, in order, covering it without gaps.
///
/// A sentence ends after a sentence delimiter, or after the closing quotation
/// that immediately follows one; the last sentence runs to the end of `text`.
/// No range is empty.
pub fn sentence_boundaries(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut characters = text.char_indices().peekable();
    let mut start = 0;
    std::iter::from_fn(move || {
        (start < text.len()).then(|| {
            let end = characters
                .find(|&(_, character)| is_sentence_delimiter(character))
                .map_or(text.len(), |(offset, delimiter)| {
                    characters
                        .next_if(|&(_, character)| is_sentence_closing_quotation(character))
                        .map_or(offset + delimiter.len_utf8(), |(offset, quote)| {
                            offset + quote.len_utf8()
                        })
                });
            let sentence = start..end;
            start = end;
            sentence
        })
    })
}

pub fn split_sentence_ja(s: &str) -> Vec<String> {
    sentence_boundaries(s)
        .map(|sentence| {
            s.get(sentence)
                .expect("sentence boundaries fall on character boundaries")
                .to_owned()
        })
        .collect()
}

/// All delimiters must remain NFC starters.
///
/// Streaming callers frame before normalizing each sentence, so a delimiter
/// that can compose with the preceding scalar would make streamed boundaries
/// differ from whole-input NFC boundaries.
pub fn is_sentence_delimiter(character: char) -> bool {
    matches!(character, '!' | '?' | '。' | '！' | '？')
}

pub fn is_sentence_closing_quotation(character: char) -> bool {
    matches!(
        character,
        ')' | '）' | '」' | '』' | '】' | '］' | '〕' | '〉' | '》' | ']'
    )
}

fn is_cjk_or_fullwidth(character: char) -> bool {
    matches!(
        character,
        '\u{3000}'..='\u{303F}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF00}'..='\u{FFEF}'
            | '\u{2E80}'..='\u{2EFF}'
            | '\u{2F00}'..='\u{2FDF}'
            | '\u{2FF0}'..='\u{2FFF}'
            | '\u{20000}'..='\u{2EBEF}'
            | '\u{2F800}'..='\u{2FA1F}'
    )
}

fn is_spaced_script_letter(character: char) -> bool {
    character.is_alphabetic() && !is_cjk_or_fullwidth(character)
}

/// Whether two adjacent token texts are both written in a script that puts
/// spaces between words: `before` ends, and `after` begins, with a letter
/// outside the Japanese and fullwidth ranges.
///
/// [`crate::token_match::display_space_before`] uses this only when a sentence
/// carries no source spans. Spans answer the question exactly; this guess is
/// wrong wherever an analyzer splits a Latin word into several tokens.
pub(crate) fn spaced_script_boundary(before: &str, after: &str) -> bool {
    matches!(
        (before.chars().next_back(), after.chars().next()),
        (Some(last), Some(first))
            if is_spaced_script_letter(last) && is_spaced_script_letter(first)
    )
}

#[cfg(test)]
mod spaced_script_boundary_tests {
    use super::spaced_script_boundary;

    #[test]
    fn only_two_letters_of_a_spaced_script_form_a_boundary() {
        for (before, after, spaced) in [
            ("machine", "learning", true),
            ("今日", "は", false),
            ("を", "DNA", false),
            ("model", "2", false),
            ("alpha", "。", false),
            ("Ａ", "Ｂ", false),
            ("𠀀", "漢", false),
            ("alpha", "", false),
            ("", "beta", false),
        ] {
            assert_eq!(
                spaced_script_boundary(before, after),
                spaced,
                "{before:?} then {after:?}"
            );
        }
    }
}

#[cfg(test)]
mod sentence_boundary_tests {
    use super::split_sentence_ja;

    #[test]
    fn a_sentence_ends_after_a_delimiter_and_at_most_one_closing_quotation() {
        for (text, sentences) in [
            ("", &[][..]),
            ("猫", &["猫"][..]),
            ("猫。犬", &["猫。", "犬"][..]),
            ("「猫。」犬", &["「猫。」", "犬"][..]),
            ("猫。」』犬", &["猫。」", "』犬"][..]),
            ("猫」犬。", &["猫」犬。"][..]),
            ("猫！？", &["猫！", "？"][..]),
            ("Yes! No?", &["Yes!", " No?"][..]),
        ] {
            assert_eq!(split_sentence_ja(text), sentences, "{text:?}");
        }
    }
}
