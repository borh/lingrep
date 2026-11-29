use std::ops::Range;

/// UTF-8 byte ranges of nonblank sentences in source order, with source whitespace.
pub fn sentence_boundaries(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut ranges = Vec::new();
    for_each_sentence_range(text, |range| ranges.push(range));
    ranges.into_iter()
}

pub(crate) fn for_each_sentence_range(text: &str, mut emit: impl FnMut(Range<usize>)) {
    for_each_sentence(text, |sentence| {
        emit(
            text.substr_range(sentence)
                .expect("sentence borrows the source text")
                .into(),
        );
    });
}

pub(crate) fn for_each_sentence<'a>(text: &'a str, mut emit: impl FnMut(&'a str)) {
    for line in text.lines() {
        let mut start = 0;
        let mut previous_end = None;
        ja_segmenter::sentences(line, |sentence| {
            let end = line
                .substr_range(sentence)
                .expect("sentence borrows the source line")
                .end;
            if let Some(previous_end) = previous_end.replace(end) {
                emit(
                    line.get(start..previous_end)
                        .expect("sentence range lies in the source line"),
                );
                start = previous_end;
            }
        });
        // Keep whitespace for source spans and TEI annotations. The gap between
        // two sentences belongs to the second one.
        if previous_end.is_some() {
            emit(line.get(start..).expect("sentence ends in the source line"));
        }
    }
}

pub fn split_sentence_ja(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    for_each_sentence(text, |sentence| sentences.push(sentence.to_owned()));
    sentences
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
    fn japanese_sentence_rules_handle_punctuation_and_preserve_source_whitespace() {
        for (text, sentences) in [
            ("", &[][..]),
            ("猫", &["猫"][..]),
            ("猫。犬", &["猫。", "犬"][..]),
            (
                "「待て。戻れ」と言う。次へ。",
                &["「待て。", "戻れ」と言う。", "次へ。"][..],
            ),
            ("猫。」』犬", &["猫。」』犬"][..]),
            ("猫！？", &["猫！？"][..]),
            (
                " 価格は3.14円。　次へ。 ",
                &[" 価格は3.14円。", "　次へ。 "][..],
            ),
            ("Yes! No?", &["Yes!", " No?"][..]),
            ("猫\n　\r\n犬", &["猫", "犬"][..]),
        ] {
            assert_eq!(split_sentence_ja(text), sentences, "{text:?}");
        }
    }
}
