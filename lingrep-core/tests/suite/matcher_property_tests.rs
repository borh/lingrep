use crate::support::{full_match, with_capture};
use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};
use lingrep_core::testing::token;
use lingrep_core::token_match::TokenInfo;

fn sentence(tc: &hegel::TestCase, limit: usize, second: &str) -> Vec<TokenInfo> {
    tc.draw(hegel::generators::binary().max_size(limit))
        .into_iter()
        .map(|symbol| token(["a", second, "z"][usize::from(symbol % 3)]))
        .collect()
}

#[hegel::test(test_cases = 100)]
fn named_and_unnamed_group_erasure_preserves_full_matches(tc: hegel::TestCase) {
    let matcher = compile_catalog(
        PatternSource::named(
            "group-erasure-property.lx",
            concat!(
                "plain := [text=a] [text=b].\n",
                "unnamed := ([text=a] [text=b]).\n",
                "named := (?<pair> [text=a] [text=b]).\n",
                "nested := ((?<outer> ([text=a] [text=b]))).",
            ),
        ),
        CompileLimits::default(),
    )
    .expect("the fixed group-erasure fixture must compile")
    .matcher;
    let tokens = sentence(&tc, 64, "b");
    let mut expected = Vec::new();
    for (start, pair) in tokens.windows(2).enumerate() {
        if pair[0].orth() != Some("a") || pair[1].orth() != Some("b") {
            continue;
        }
        for (pattern, capture) in [
            ("named", Some("pair")),
            ("nested", Some("outer")),
            ("plain", None),
            ("unnamed", None),
        ] {
            let hit = full_match(pattern, start, start + 2);
            expected.push(match capture {
                Some(name) => with_capture(hit, name, start, start + 2),
                None => hit,
            });
        }
    }
    assert_eq!(matcher.find_matches(&tokens), expected);
}

#[hegel::test(test_cases = 500, derandomize = true)]
fn previous_token_matches_exactly_the_x_after_a(tc: hegel::TestCase) {
    let matcher = compile_catalog(
        PatternSource::named(
            "previous-token-differential.lx",
            concat!(
                "pattern specialized := preceded_by([text=a]) [text=x].\n",
                "pattern general := preceded_by(([text=a])) [text=x].",
            ),
        ),
        CompileLimits::default(),
    )
    .expect("differential fixture must compile")
    .matcher;
    let tokens = sentence(&tc, 96, "x");
    let mut expected = Vec::new();
    for (i, pair) in tokens.windows(2).enumerate() {
        if pair[0].orth() == Some("a") && pair[1].orth() == Some("x") {
            expected.push(full_match("general", i + 1, i + 2));
            expected.push(full_match("specialized", i + 1, i + 2));
        }
    }
    assert_eq!(matcher.find_matches(&tokens), expected);
}

#[test]
fn regex_matches_and_captures_in_each_context() {
    let matcher = compile_catalog(
        PatternSource::named(
            "predicate-context-differential.lx",
            concat!(
                "pattern nfa := [text~/^a+$/].\n",
                "pattern previous := preceded_by([text~/^a+$/]) [text=x].\n",
                "pattern assertion := [text=x] followed_by(([text~/^a+$/])).\n",
                "pattern capture := (?<v> [text~/^a+$/]).",
            ),
        ),
        CompileLimits::default(),
    )
    .expect("four-context predicate fixture must compile")
    .matcher;
    let hits = [
        full_match("assertion", 0, 1),
        with_capture(full_match("capture", 1, 2), "v", 1, 2),
        full_match("nfa", 1, 2),
        full_match("previous", 2, 3),
    ];
    for value in [
        Some("a"),
        Some("aa"),
        Some("aaa"),
        Some("b"),
        Some("あ"),
        Some(""),
        None,
        Some("ab"),
        Some("ba"),
    ] {
        let tokens = [token("x"), value.map_or_default(token), token("x")];
        let expected: &[_] = match value {
            Some("a" | "aa" | "aaa") => &hits,
            _ => &[],
        };
        assert_eq!(matcher.find_matches(&tokens), expected, "{value:?}");
    }
}
