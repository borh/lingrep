//! Surface-derived base forms for out-of-vocabulary words against the packaged UniDic dictionary.
//!
//! Verifies that unknown-word records from the packaged dictionary still exercise
//! the base-form fallback tested with a synthetic fixture in `token_match`.

use lingrep_core::testing::{compile_test_pattern, tokenize_japanese};
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo, TokenInfoTrait};

/// Probe string absent from all packaged UniDic dictionaries.
const OUT_OF_VOCABULARY: &str = "qwertyzxcv";

fn unknown_token() -> TokenInfo {
    tokenize_japanese(&format!("これは{OUT_OF_VOCABULARY}です"))
        .into_iter()
        .find(|token| {
            token
                .get(TokenAttributeIndex::Orth)
                .map(compact_str::CompactString::as_str)
                == Some(OUT_OF_VOCABULARY)
        })
        .expect("the probe string must survive as one token")
}

#[test]
fn the_real_dictionary_still_produces_an_unknown_token_for_the_probe_string() {
    assert_eq!(
        unknown_token()
            .get(TokenAttributeIndex::LexType)
            .map(compact_str::CompactString::as_str),
        Some("unknown")
    );
}

#[test]
fn base_form_predicates_reach_unknown_word_material() {
    let tokens = tokenize_japanese(&format!("これは{OUT_OF_VOCABULARY}です"));

    for definition in [
        format!("[unidic.orthbase={OUT_OF_VOCABULARY}]"),
        format!("[lemma={OUT_OF_VOCABULARY}]"),
    ] {
        let matcher = compile_test_pattern(&definition);
        assert_eq!(
            matcher.find_matches(&tokens).len(),
            1,
            "{definition} must match the unknown-word token"
        );
    }
}

#[test]
fn the_real_dictionary_leaves_the_phonological_attributes_absent() {
    let token = unknown_token();

    for attribute in [
        TokenAttributeIndex::Pron,
        TokenAttributeIndex::PronBase,
        TokenAttributeIndex::Kana,
        TokenAttributeIndex::KanaBase,
        TokenAttributeIndex::Form,
        TokenAttributeIndex::FormBase,
        TokenAttributeIndex::LForm,
    ] {
        assert!(
            token.get(attribute).is_none(),
            "{attribute:?} must remain absent on unknown-word tokens"
        );
    }
}
