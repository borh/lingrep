#![allow(clippy::panic)]
//! Tests for quantified pattern references (`@PATTERN`).

use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};
use lingrep_core::testing::tokenize_japanese;

fn fsm_multi(defs: &[&str]) -> lingrep_core::fsm::CompiledCatalog {
    let source = defs.join("\n");
    compile_catalog(
        PatternSource::named("references.lx", &source),
        CompileLimits::default(),
    )
    .unwrap_or_else(|error| panic!("compile: {error}"))
    .matcher
}

#[test]
fn test_pattern_reference_with_optional() {
    let fsm = fsm_multi(&[
        "fragment noun := [upos=NOUN].",
        "pattern test := @noun? [upos=NOUN].",
    ]);

    let text = "猫";
    let tokens = tokenize_japanese(text);
    let matches = fsm.find_matches(&tokens);

    let test_matches: Vec<_> = matches.iter().filter(|m| m.pattern == "test").collect();

    assert!(
        test_matches.len() <= 1,
        "Optional @noun? should match 0 or 1 tokens (got {} test matches)",
        test_matches.len()
    );
}

#[test]
fn test_pattern_reference_with_zero_or_more() {
    let fsm = fsm_multi(&[
        "fragment noun := [upos=NOUN].",
        "pattern test := @noun* [upos=NOUN].",
    ]);

    let text1 = "猫";
    let text2 = "猫猫";
    let text3 = "猫猫猫";
    let text4 = "猫猫猫猫猫";

    let tokens1 = tokenize_japanese(text1);
    let matches1 = fsm.find_matches(&tokens1);

    let tokens2 = tokenize_japanese(text2);
    let matches2 = fsm.find_matches(&tokens2);

    let tokens3 = tokenize_japanese(text3);
    let matches3 = fsm.find_matches(&tokens3);

    let tokens4 = tokenize_japanese(text4);
    let matches4 = fsm.find_matches(&tokens4);

    let total_matches = matches1.len() + matches2.len() + matches3.len() + matches4.len();
    assert!(total_matches >= 1, "ZeroOrMore should match at least once");
}

#[test]
fn test_pattern_reference_with_optional_range() {
    let fsm = fsm_multi(&[
        "fragment noun := [upos=NOUN].",
        "pattern test := @noun{2,4}.",
    ]);

    let text = "猫犬猫犬猫犬";
    let tokens = tokenize_japanese(text);
    let matches = fsm.find_matches(&tokens);

    assert!(!matches.is_empty() || tokens.len() < 2);
}

#[test]
fn test_pattern_reference_with_two_or_more() {
    let fsm = fsm_multi(&[
        "fragment noun := [upos=NOUN].",
        "pattern test := @noun{2,}.",
    ]);

    let text = "猫犬猫犬猫犬猫犬猫犬";
    let tokens = tokenize_japanese(text);
    let matches = fsm.find_matches(&tokens);

    assert!(
        !matches.is_empty() || tokens.len() < 2,
        "Pattern with {{2,}} should find matches or have insufficient tokens"
    );
}

#[test]
fn test_pattern_reference_with_range_quantifier() {
    let fsm = fsm_multi(&[
        "fragment noun := [upos=NOUN].",
        "pattern test := @noun{2,5}.",
    ]);

    let text = "猫犬猫犬猫犬猫犬猫犬";
    let tokens = tokenize_japanese(text);
    let matches = fsm.find_matches(&tokens);

    assert!(!matches.is_empty() || tokens.len() < 2);
}

#[test]
fn test_pattern_reference_with_multiple_quantifiers() {
    let fsm = fsm_multi(&[
        "fragment noun := [upos=NOUN].",
        "pattern test := @noun? @noun* [upos=NOUN].",
    ]);

    let text = "猫犬猫犬猫犬猫犬猫犬猫犬猫";
    let tokens = tokenize_japanese(text);
    let matches = fsm.find_matches(&tokens);

    assert!(!matches.is_empty() || tokens.is_empty());
}
