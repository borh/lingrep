use crate::support::{full_match as match_at, with_capture};
use lingrep_core::fsm::{
    CompileLimits, CompiledCatalog, FsmBuilder, PatternSource, compile_catalog,
};
use lingrep_core::testing::token;
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

fn matcher(source: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("contract.lx", source),
        CompileLimits::default(),
    )
    .expect("valid matcher fixture")
    .matcher
}

#[test]
fn repetition_stops_before_the_first_nonmatching_terminator() {
    let tokens = [
        ("私", "代名詞"),
        ("は", "助詞"),
        ("と", "助詞"),
        ("も", "助詞"),
        ("行く", "動詞"),
    ]
    .map(|(text, pos)| {
        let mut t = token(text);
        t.set(TokenAttributeIndex::Pos1, pos.into());
        t
    });
    assert_eq!(
        matcher("particle_run := [unidic.pos1=助詞]+.").find_matches(&tokens),
        [1, 2, 3].map(|start| match_at("particle_run", start, 4))
    );
}

#[test]
fn empty_catalog_or_empty_sentence_yields_no_hits() {
    let empty: [TokenInfo; 0] = [];
    let no_patterns = matcher("");
    assert!(no_patterns.find_matches(&empty).is_empty());
    assert!(no_patterns.find_matches(&[token("a")]).is_empty());
    assert!(matcher("p := [text=a].").find_matches(&empty).is_empty());
}

#[test]
fn matcher_emits_canonical_order_regardless_of_declaration_order() {
    let tokens = [token("a"), token("b"), token("a")];
    let expected = [
        match_at("a", 0, 1),
        match_at("b", 0, 1),
        match_at("ab", 0, 2),
        match_at("a", 2, 3),
        match_at("b", 2, 3),
    ];
    for source in [
        "b := [text=a]. ab := @a [text=b]. a := [text=a].",
        "a := [text=a]. b := [text=a]. ab := @a [text=b].",
    ] {
        let catalog = matcher(source);
        for _ in 0..2 {
            assert_eq!(catalog.find_matches(&tokens), expected, "{source}");
        }
    }
}

#[test]
fn canonicalization_orders_ties_by_start_end_then_pattern() {
    let expected = [
        match_at("a", 1, 2),
        match_at("b", 1, 2),
        match_at("a", 1, 3),
        match_at("b", 2, 3),
    ];
    let mut hits = expected.clone();
    hits.reverse();
    lingrep_core::fsm::matcher::canonicalize_matches(&mut hits);
    assert_eq!(hits, expected);
}

#[test]
fn match_equality_distinguishes_captures() {
    let bare = match_at("p", 1, 2);
    assert_ne!(bare, with_capture(bare.clone(), "g", 1, 2));
}

#[test]
fn public_builder_produces_the_only_standard_matcher() {
    let mut builder = FsmBuilder::new();
    builder
        .add_definition(PatternSource::named("p.lx", "p := [text=a]."))
        .expect("valid definition");
    let matcher = builder.build().expect("valid catalog").matcher;

    assert_eq!(
        matcher.find_matches(&[token("a")]),
        vec![match_at("p", 0, 1)],
    );
}

#[test]
fn captureless_regular_lookaround_guards_matches_at_token_boundaries() {
    let matcher = matcher(concat!(
        "pattern before := preceded_by([text=a] [text=b]*) [text=x].\n",
        "pattern not_before := not_preceded_by([text=z]+) [text=x].\n",
        "pattern after := [text=x] followed_by([text=a] [text=b]).\n",
        "pattern not_after := [text=x] not_followed_by([text=z]).\n",
        "pattern nested := [text=x] followed_by([text=a] not_followed_by([text=z])).",
    ));
    let tokens = [token("a"), token("b"), token("x"), token("a"), token("b")];

    assert_eq!(
        matcher.find_matches(&tokens),
        vec![
            match_at("after", 2, 3),
            match_at("before", 2, 3),
            match_at("nested", 2, 3),
            match_at("not_after", 2, 3),
            match_at("not_before", 2, 3),
        ],
    );
}

#[test]
fn captures_and_span_equality_share_the_sentence_lookaround_facts() {
    let capture = matcher("p := (?<whole> [text=x] followed_by([text=a])).");
    assert_eq!(
        capture.find_matches(&[token("x"), token("a")]),
        [with_capture(match_at("p", 0, 1), "whole", 0, 1)]
    );
    let equality =
        matcher("p := (?<unit> [text=x] followed_by([text=a])) [text=a] same_as($unit).");
    assert_eq!(
        equality.find_matches(&[token("x"), token("a"), token("x")]),
        [with_capture(match_at("p", 0, 3), "unit", 0, 1)]
    );
}

#[test]
fn lookaround_handles_sentence_boundaries_and_nullable_bodies() {
    let matcher = matcher(concat!(
        "pattern start_negative := not_preceded_by([text=a]) [text=x].\n",
        "pattern end_negative := [text=x] not_followed_by([text=a]).\n",
        "pattern start_anchor := preceded_by(^) [text=x].\n",
        "pattern end_anchor := [text=x] followed_by($).\n",
        "pattern nullable := followed_by([text=a]?) [text=x].",
    ));

    assert_eq!(
        matcher.find_matches(&[token("x")]),
        [
            "end_anchor",
            "end_negative",
            "nullable",
            "start_anchor",
            "start_negative"
        ]
        .map(|name| match_at(name, 0, 1))
    );
}

#[test]
fn nested_previous_token_requires_both_contexts() {
    let catalog = matcher("p := preceded_by(preceded_by([text=a]) [text=b]) [text=x].");
    assert_eq!(
        catalog.find_matches(&["a", "b", "x"].map(token)),
        [match_at("p", 2, 3)]
    );
    assert!(catalog.find_matches(&["c", "b", "x"].map(token)).is_empty());
}

#[test]
fn sentences_around_256_tokens_publish_the_same_required_literal_matches() {
    let fsm = matcher("pattern run := [text=a]+ [text=z].");
    for length in [255, 256, 257] {
        let run = vec![token("a"); length - 1];
        for (last, matching) in [("z", true), ("a", false), ("b", false)] {
            let mut tokens = run.clone();
            tokens.push(token(last));
            let expected = (0..length - 1)
                .filter(|_| matching)
                .map(|start| match_at("run", start, length))
                .collect::<Vec<_>>();
            assert_eq!(fsm.find_matches(&tokens), expected, "{length} {last}");
        }
        let mut without_run = vec![token("b"); length - 1];
        without_run.push(token("z"));
        assert_eq!(fsm.find_matches(&without_run), [], "{length}");
    }
}
