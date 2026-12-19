#![allow(clippy::needless_borrow)]
//! End-to-end matching tests for token attribute conjunctions (`&`).
//!
//! Conjunctions of three or more constraints lower from a flat
//! `attribute_conjunction` CST node; these tests verify that every member is
//! evaluated.

use lingrep_core::testing::{compile_test_pattern, tokenize_japanese};

#[test]
fn test_and_pos_and_cform() {
    let matcher = compile_test_pattern("[upos=VERB & unidic.cform=終止形]");

    let text = "食べる";
    let tokens = tokenize_japanese(text);
    let _matches = matcher.find_matches(&tokens);
}

#[test]
fn test_and_both_constraints_must_match() {
    let matcher = compile_test_pattern("[upos=VERB & unidic.cform=終止形]");

    let text = "行く";
    let tokens = tokenize_japanese(text);
    let matches = matcher.find_matches(&tokens);

    assert_eq!(matches.len(), 0, "Should not match VERB without 終止形");
}

#[test]
fn test_and_three_constraints() {
    let matcher = compile_test_pattern("[upos=VERB & unidic.cform=終止形 & unidic.cform~/.*る$/]");

    let text = "食べる";
    let tokens = tokenize_japanese(text);
    let matches = matcher.find_matches(&tokens);

    assert_eq!(
        matches.len(),
        0,
        "3-constraint AND should evaluate all 3; \
              pos=VERB holds but neither cform constraint matches the \
              subcategorized cform 終止形-一般"
    );
}

#[test]
fn test_and_three_constraints_all_match() {
    let matcher =
        compile_test_pattern("[upos=VERB & unidic.cform~/終止形.*/ & unidic.cform~/.*一般$/]");

    let text = "食べる";
    let tokens = tokenize_japanese(text);
    let matches = matcher.find_matches(&tokens);

    assert_eq!(
        matches.len(),
        1,
        "3-constraint AND where all 3 hold should match"
    );
}

#[test]
fn test_and_three_constraints_first_passes_second_fails() {
    let matcher =
        compile_test_pattern("[upos=VERB & unidic.cform=連用形 & unidic.cform~/終止形.*/]");

    let text = "食べる";
    let tokens = tokenize_japanese(text);
    let matches = matcher.find_matches(&tokens);

    assert_eq!(
        matches.len(),
        0,
        "a failing 2nd constraint must reject the AND \
              even when the 1st and 3rd pass"
    );
}

#[test]
fn test_and_no_constraint_matches() {
    let matcher = compile_test_pattern("[upos=VERB & unidic.cform=終止形]");

    let text = "猫";
    let tokens = tokenize_japanese(text);
    let matches = matcher.find_matches(&tokens);

    assert_eq!(matches.len(), 0, "Should not match NOUN");
}

#[test]
fn test_and_empty_cform() {
    let matcher = compile_test_pattern("[upos=NOUN & unidic.cform~/^$/]");

    let text = "猫";
    let tokens = tokenize_japanese(text);
    let _matches = matcher.find_matches(&tokens);
}

#[test]
fn test_and_or_combination() {
    let matcher = compile_test_pattern("[upos=VERB & unidic.cform~/終止形|連用形/]");

    let text = "食べる";
    let tokens = tokenize_japanese(text);
    let _matches = matcher.find_matches(&tokens);
}

#[test]
fn test_and_multiple_tokens() {
    let matcher = compile_test_pattern("[upos=VERB & unidic.cform=終止形] [upos=AUX]");

    let text = "食べるだ";
    let tokens = tokenize_japanese(text);
    let _matches = matcher.find_matches(&tokens);
}
