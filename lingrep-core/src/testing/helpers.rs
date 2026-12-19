use crate::fsm::{CompiledCatalog, FsmBuilder, PatternSource};

/// Compiles a single pattern named `test`.
pub fn compile_test_pattern(pattern: &str) -> CompiledCatalog {
    let mut builder = FsmBuilder::new();

    // Explicit `pattern` keyword allows naming the definition `test`, which is a declaration keyword.
    let pattern_str = format!("pattern test := {pattern}.");
    builder
        .add_definition(PatternSource::named("test.lx", &pattern_str))
        .expect("Failed to add pattern");
    builder.build().expect("Failed to build matcher").matcher
}

/// Tokenizes `text` with the shared test tokenizer.
pub fn tokenize_japanese(text: &str) -> Vec<crate::token_match::TokenInfo> {
    crate::testing::tokenize(text, crate::testing::test_tokenizer())
}

/// Constructs a [`TokenInfo`](crate::token_match::TokenInfo) with only
/// [`TokenAttributeIndex::Orth`](crate::token_match::TokenAttributeIndex::Orth) set.
pub fn token(orth: &str) -> crate::token_match::TokenInfo {
    let mut token = crate::token_match::TokenInfo::default();
    token.set(crate::token_match::TokenAttributeIndex::Orth, orth.into());
    token
}

/// Builds a sentence with `words` placed sequentially in `source` and carrying their source spans.
///
/// # Panics
///
/// Panics if any word does not occur in `source` after the previous word.
pub fn placed_tokens(source: &str, words: &[&str]) -> crate::token_match::TokenInfoSentence {
    let mut at = 0;
    let ranges = words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let start = at
                + source
                    .get(at..)
                    .and_then(|rest| rest.find(word))
                    .expect("word occurs in order");
            at = start + word.len();
            (start..at, index..index + 1)
        })
        .collect::<Vec<_>>();
    let spans = crate::token_match::CharSpan::from_surface_ranges(source, words.len(), ranges)
        .expect("words cover the source in order");
    crate::token_match::TokenInfoSentence::new(
        words.iter().map(|word| token(word)).collect(),
        Some(std::sync::Arc::new(spans)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_tokenizer;
    use crate::token_match::{TokenInfo, tokenize};

    #[test]
    fn compiles_one_test_pattern() {
        let matcher = compile_test_pattern("[upos=NOUN]");
        let tokenizer = test_tokenizer();
        let tokens: Vec<TokenInfo> = tokenize("名詞です。", tokenizer);
        let matches = matcher.find_matches(&tokens);

        assert!(!matches.is_empty());
    }
}
