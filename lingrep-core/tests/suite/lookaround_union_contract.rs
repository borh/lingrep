use crate::support::{full_match, token_with};
use lingrep_core::fsm::{CompileLimits, Match, PatternSource, compile_catalog};
use lingrep_core::testing::token;
use lingrep_core::token_match::{
    TokenAttributeIndex::{Orth, Pos1},
    TokenInfo,
};

fn matches(source: &str, tokens: &[TokenInfo]) -> Vec<Match> {
    compile_catalog(
        PatternSource::named("lookaround-union.lx", source),
        CompileLimits::default(),
    )
    .expect("valid lookaround fixture")
    .matcher
    .find_matches(tokens)
}

fn check(source: &str, tokens: &[TokenInfo], starts: &[usize]) {
    let expected: Vec<_> = starts.iter().map(|&i| full_match("p", i, i + 1)).collect();
    assert_eq!(matches(source, tokens), expected, "{source}");
}

#[test]
fn lookaround_accepts_either_branch_and_negation_requires_neither() {
    let forward = ["x", "a", "x", "b", "x", "c"].map(token);
    let reverse = ["a", "x", "b", "x", "c", "x"].map(token);
    for (body, yes, no) in [
        ("[text=a]", &[0][..], &[2, 4][..]),
        ("[text=b]", &[2], &[0, 4]),
        ("[text=a] | [text=b]", &[0, 2], &[4]),
        ("[text=a] | [text=a]", &[0], &[2, 4]),
    ] {
        for (prefix, starts) in [("", yes), ("not_", no)] {
            check(
                &format!("p := [text=x] {prefix}followed_by({body})."),
                &forward,
                starts,
            );
            let reversed: Vec<_> = starts.iter().map(|i| i + 1).collect();
            check(
                &format!("p := {prefix}preceded_by({body}) [text=x]."),
                &reverse,
                &reversed,
            );
        }
    }
}

#[test]
fn overlapping_branches_count_each_hit_once() {
    let sentence = [("a", "P"), ("a", "Q"), ("d", "P"), ("e", "Q")]
        .into_iter()
        .flat_map(|(text, pos)| [token("x"), token_with(&[(Orth, text), (Pos1, pos)])])
        .collect::<Vec<_>>();
    check("p := [text=x] followed_by([text=a]).", &sentence, &[0, 2]);
    check(
        "p := [text=x] followed_by([unidic.pos1=P]).",
        &sentence,
        &[0, 4],
    );
    check(
        "p := [text=x] followed_by([text=a] | [unidic.pos1=P]).",
        &sentence,
        &[0, 2, 4],
    );
}

#[test]
fn nested_and_flat_alternations_negate_the_whole_union() {
    let sentence = ["x", "a", "x", "b", "x", "c", "x", "d"].map(token);
    for (prefix, starts) in [("", &[0, 2, 4][..]), ("not_", &[6])] {
        check(
            &format!(
                "fragment BC := [text=b] | [text=c].\np := [text=x] {prefix}followed_by([text=a] | @BC)."
            ),
            &sentence,
            starts,
        );
        check(
            &format!("p := [text=x] {prefix}followed_by([text=a] | [text=b] | [text=c])."),
            &sentence,
            starts,
        );
    }
}

#[test]
fn negation_holds_at_the_sentence_end() {
    let pair = ["x", "b"].map(token);
    for (len, positive, negative) in [(0, &[][..], &[][..]), (1, &[], &[0]), (2, &[0], &[])] {
        check(
            "p := [text=x] followed_by([text=a] | [text=b]).",
            &pair[..len],
            positive,
        );
        check(
            "p := [text=x] not_followed_by([text=a] | [text=b]).",
            &pair[..len],
            negative,
        );
    }
}

#[test]
fn shared_fragments_preserve_match_identity_and_order() {
    let sentence = ["x", "a", "y", "b", "x", "c", "y", "a"].map(token);
    let shared = "fragment A := [text=a].
                  fragment B := [text=b].
                  p := [text=x] followed_by(@A | @B).
                  q := [text=y] followed_by(@A | @B).
                  r := [text=y] followed_by(@A).";
    assert_eq!(
        matches(shared, &sentence),
        [
            full_match("p", 0, 1),
            full_match("q", 2, 3),
            full_match("q", 6, 7),
            full_match("r", 6, 7),
        ]
    );
    check(
        "p := [text=x] followed_by([text=a] | [text=b]).",
        &sentence,
        &[0],
    );
    check(
        "fragment A := [text=a]. fragment B := [text=b]. p := [text=x] followed_by(@A | @B).",
        &["x", "a", "x", "b", "x", "c"].map(token),
        &[0, 2],
    );
}
