//! Tests for raw and post-policy example verification in `verify_examples`.

use lingrep_core::fsm::{
    CompileLimits, CompiledCatalog, ExampleFailureKind, PatternSource, compile_catalog,
    verify_examples,
};
use lingrep_core::testing::tokenize_japanese;

fn matcher(text: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("claims.lx", text),
        CompileLimits::default(),
    )
    .expect("catalog compiles")
    .matcher
}

fn report(text: &str) -> lingrep_core::fsm::ExampleReport {
    verify_examples(&matcher(text), &|text| tokenize_japanese(text))
}

#[test]
fn a_renamed_definition_still_verifies_against_its_published_name() {
    let report = report(
        r#"
output_name: "published"
examples: ["研究"]
authored := [text=研究].
"#,
    );
    assert_eq!(report.failures, Vec::new(), "raw pass: {report:#?}");
    assert_eq!(
        report.post_policy_failures,
        Vec::new(),
        "post-policy pass: {report:#?}"
    );
    assert_eq!(report.checked, 1);
    assert_eq!(report.post_policy_checked, 1);
}

#[test]
fn an_example_whose_record_policy_suppresses_fails_post_policy_only() {
    let report = report(
        r#"
examples: ["研究が進む"]
mid := [text=研究].

policy
  admit @mid terminal: {exact: true, anchor: sentence_end}.
end
"#,
    );
    assert_eq!(
        report.failures,
        Vec::new(),
        "the definition does match its example: {report:#?}"
    );
    assert_eq!(report.post_policy_failures.len(), 1, "{report:#?}");
    assert_eq!(report.post_policy_failures[0].definition, "mid");
    assert_eq!(
        report.post_policy_failures[0].kind,
        ExampleFailureKind::ExpectedMatch
    );
}

#[test]
fn a_counterexample_that_policy_suppresses_passes_post_policy() {
    let report = report(
        r#"
counterexamples: ["研究が進む"]
mid := [text=研究].

policy
  admit @mid terminal: {exact: true, anchor: sentence_end}.
end
"#,
    );
    assert_eq!(report.post_policy_failures, Vec::new(), "{report:#?}");
    assert_eq!(report.post_policy_checked, 1);
    assert_eq!(report.failures.len(), 1, "{report:#?}");
    assert_eq!(report.failures[0].kind, ExampleFailureKind::UnexpectedMatch);
}

#[test]
fn a_catalog_with_no_policy_runs_no_second_pass() {
    let report = report(
        r#"
examples: ["研究"]
plain := [text=研究].
"#,
    );
    assert_eq!(report.checked, 1);
    assert_eq!(report.post_policy_checked, 0);
    assert_eq!(report.post_policy_failures, Vec::new());
}

#[test]
fn a_malformed_claim_is_reported_once_not_twice() {
    let report = report(
        r#"
output_name: "published"
examples: "not a list"
broken := [text=研究].
"#,
    );
    assert_eq!(report.failures.len(), 1, "{report:#?}");
    assert_eq!(report.failures[0].kind, ExampleFailureKind::Malformed);
    assert_eq!(report.post_policy_failures, Vec::new(), "{report:#?}");
}

#[test]
fn a_limit_checks_the_first_entries_in_catalog_order_and_counts_the_rest() {
    use lingrep_core::fsm::{declared_claims, try_verify_examples_within};
    let matcher = matcher(
        r#"
output_name: "published"
examples: ["研究"]
counterexamples: ["研究", 42, "調査"]
authored := [text=研究].
examples: ["調査"]
other := [text=研究].
"#,
    );
    let claims: Vec<_> = declared_claims(&matcher)
        .map(|(definition, must_match, entry)| (definition.as_str(), must_match, entry))
        .collect();
    assert_eq!(
        claims,
        vec![
            ("authored", true, "研究"),
            ("authored", false, "研究"),
            ("authored", false, "調査"),
            ("other", true, "調査"),
        ]
    );

    let within = |limit| {
        try_verify_examples_within(&matcher, &|text| tokenize_japanese(text), limit)
            .expect("the claims are matched")
    };
    let limited = within(3);
    assert_eq!(
        (
            limited.checked,
            limited.post_policy_checked,
            limited.unchecked
        ),
        (3, 3, 1)
    );
    let kinds = |report: &lingrep_core::fsm::ExampleReport| {
        report
            .failures
            .iter()
            .map(|failure| (failure.definition.clone(), failure.kind.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        kinds(&limited),
        vec![
            ("authored".to_owned(), ExampleFailureKind::Malformed),
            ("authored".to_owned(), ExampleFailureKind::UnexpectedMatch),
        ],
        "a malformed entry is reported and takes none of the limit"
    );
    assert_eq!(limited.post_policy_failures.len(), 1);

    let unlimited = within(usize::MAX);
    assert_eq!((unlimited.checked, unlimited.unchecked), (4, 0));
    assert_eq!(kinds(&unlimited).len(), 3);
    assert_eq!(
        unlimited,
        verify_examples(&matcher, &|text| tokenize_japanese(text))
    );
}

#[test]
fn malformed_span_claims_do_not_consume_the_verification_limit() {
    let catalog = matcher(
        r#"
examples: [{text:"猫", spans:[]}, {text:"猫", spans:[[1,0]]}, {text:"猫", spans:[[0,1,2]]}, {text:"猫", spans:[[0,1]], typo:true}, {text:"猫", spans:[[0,1]]}, "猫"]
counterexamples: [{text:"猫", spans:[[0,1]]}]
cat := 猫.
"#,
    );
    let report =
        lingrep_core::fsm::try_verify_examples_within(&catalog, &|text| tokenize_japanese(text), 1)
            .unwrap();
    assert_eq!((report.checked, report.unchecked), (1, 1));
    assert_eq!(report.failures.len(), 5);
    assert!(
        report
            .failures
            .iter()
            .all(|f| f.kind == ExampleFailureKind::Malformed)
    );
}
