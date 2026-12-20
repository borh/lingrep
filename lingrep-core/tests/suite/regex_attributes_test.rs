use crate::support::full_match;
use lingrep_core::testing::{compile_test_pattern, tokenize_japanese};

#[test]
fn regex_attribute_matches_the_entire_token() {
    for (pattern, text) in [
        ("[lemma~/^(猫|犬)$/]", "猫"),
        ("[lemma~/^(食べる|行く)$/]", "食べる"),
        ("[lemma~/.*る$/]", "食べる"),
        (r"[lemma~/^\w+$/]", "食べる"),
        ("[upos~/^[NV]/]", "猫"),
    ] {
        let matcher = compile_test_pattern(pattern);
        let matches = matcher.find_matches(&tokenize_japanese(text));
        assert_eq!(matches, [full_match("test", 0, 1)], "{pattern}");
    }
}

#[test]
fn test_regex_orth_not_match() {
    let matcher = compile_test_pattern("[text~/^(猫|犬)$/]");
    assert!(
        matcher
            .find_matches(&tokenize_japanese("食べる"))
            .is_empty()
    );
}
