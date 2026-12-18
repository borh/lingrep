use crate::support::{full_match, token_with, with_capture};
use lingrep_core::fsm::{CompileLimits, DiagnosticCode, PatternSource, compile_catalog};
use lingrep_core::testing::token;
use lingrep_core::token_match::{
    AttributeKey,
    TokenAttributeIndex::{Kana, Lemma, Orth, Pron},
};

fn matcher(source: &str) -> lingrep_core::fsm::CompiledCatalog {
    compile_catalog(
        PatternSource::named("span-equality.lx", source),
        CompileLimits::default(),
    )
    .expect("valid span equality fixture")
    .matcher
}

#[test]
fn a_span_equality_binding_survives_a_failing_one_at_the_same_position() {
    let tokens = ["a", "b", "a", "b"].map(token);
    for (pattern, body) in [("redup", "(?<unit> a b)"), ("p", "([]* (?<unit> []{1,2}))")] {
        let source = format!("pattern {pattern} := {body} same_as($unit).");
        assert_eq!(
            matcher(&source).find_matches(&tokens),
            [with_capture(full_match(pattern, 0, 4), "unit", 0, 2)],
            "{source}"
        );
    }
}

#[test]
fn greedy_capture_falls_back_to_a_shorter_successful_width() {
    let matcher = matcher("pattern p := (?<u> a{1,3}) same_as($u).");
    assert_eq!(
        matcher.find_matches(&["a"; 4].map(token)),
        [
            with_capture(full_match("p", 0, 4), "u", 0, 2),
            with_capture(full_match("p", 2, 4), "u", 2, 3),
        ]
    );
}

#[test]
fn rejects_nullable_unbounded_and_too_wide_referenced_captures() {
    for (source, code) in [
        (
            "pattern p := (?<u> a?) same_as($u).",
            DiagnosticCode::BackreferencedCaptureNullable,
        ),
        (
            "pattern p := (?<u> a+) same_as($u).",
            DiagnosticCode::BackreferencedCaptureUnbounded,
        ),
        (
            "pattern p := (?<u> a{9}) same_as($u).",
            DiagnosticCode::BackreferencedCaptureTooWide,
        ),
    ] {
        let error = compile_catalog(
            PatternSource::named("invalid.lx", source),
            CompileLimits::default(),
        )
        .err()
        .expect("invalid capture must be rejected");
        assert_eq!(error.diagnostics[0].code(), code, "source {source}");
    }
}

#[test]
fn required_attributes_cover_the_history_plan() {
    let matcher = matcher("pattern p := (?<u> [lemma=x]) same_as($u, by=unidic.kana).");
    assert_eq!(
        matcher.required_attributes(),
        vec![
            AttributeKey::new("lemma").expect("valid attribute"),
            AttributeKey::new("unidic.kana").expect("valid attribute"),
        ]
    );
    let tokens = [
        token_with(&[(Orth, "a"), (Lemma, "x"), (Kana, "same"), (Pron, "A")]),
        token_with(&[(Orth, "b"), (Lemma, "y"), (Kana, "same"), (Pron, "B")]),
    ];
    assert_eq!(
        matcher.find_matches(&tokens),
        [with_capture(full_match("p", 0, 2), "u", 0, 1)]
    );
}

#[test]
fn repeated_same_as_occurrences_compare_one_capture() {
    let matcher = matcher("pattern p := (?<u> a) same_as($u) same_as($u).");
    assert_eq!(
        matcher.find_matches(&["a"; 3].map(token)),
        [with_capture(full_match("p", 0, 3), "u", 0, 1)]
    );
    assert!(matcher.find_matches(&["a", "a", "b"].map(token)).is_empty());
}

#[test]
fn same_as_checks_every_position_of_the_selected_attribute() {
    for (projection, attribute) in [
        ("text", Orth),
        ("lemma", Lemma),
        ("unidic.kana", Kana),
        ("unidic.pron", Pron),
    ] {
        for width in 1..=8 {
            let source = format!("pattern p := (?<u> []{{{width}}}) same_as($u, by={projection}).");
            let matcher = matcher(&source);
            let mut tokens = (0..2 * width)
                .map(|i| {
                    let mut word = token_with(&[
                        (Orth, if i < width { "x" } else { "y" }),
                        (Lemma, "same"),
                        (Kana, "同"),
                        (Pron, "ドウ"),
                    ]);
                    word.set(attribute, (i % width).to_string().into());
                    word
                })
                .collect::<Vec<_>>();
            assert_eq!(
                matcher.find_matches(&tokens),
                [with_capture(full_match("p", 0, 2 * width), "u", 0, width)],
                "{source}"
            );
            for i in 0..width {
                tokens[width + i].set(attribute, "different".into());
                assert!(
                    matcher.find_matches(&tokens).is_empty(),
                    "{source} mismatch at {i}"
                );
                tokens[width + i].set(attribute, i.to_string().into());
            }
        }
    }
}

#[test]
fn missing_values_never_satisfy_same_as() {
    let matcher = matcher("pattern p := (?<u> x) same_as($u, by=lemma).");
    let present = token_with(&[(Orth, "x"), (Lemma, "x")]);
    for pair in [
        [token("x"), token("x")],
        [token("x"), present.clone()],
        [present, token("x")],
    ] {
        assert!(matcher.find_matches(&pair).is_empty());
    }
}
