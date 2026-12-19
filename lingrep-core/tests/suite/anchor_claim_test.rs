//! Verification tests for declared anchor `max_nesting` claims.
//!
//! Structural claim validation lives in `policy_compile_test`; these tests
//! execute tokenized witness and divergence claims against the test dictionary.

use crate::policy_helpers::{PUNCT_ANCHOR, verify_claims};
use lingrep_core::fsm::ClaimFailureKind;

fn with_witness(entry: &str) -> String {
    PUNCT_ANCHOR.replace(
        r#"witness: ["これは重要である|。"]"#,
        &format!("witness: [\"{entry}\"]"),
    )
}

fn with_divergence(entry: &str) -> String {
    PUNCT_ANCHOR.replace(
        r#"divergence: ["これは重要である|（田中）。"]"#,
        &format!("divergence: [\"{entry}\"]"),
    )
}

#[test]
fn a_depth_zero_nesting_claim_verifies() {
    let report = verify_claims(PUNCT_ANCHOR);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.checked, 2, "one witness and one divergence");
}

#[test]
fn a_catalog_declaring_no_anchor_checks_nothing() {
    let report = verify_claims("pattern toiu := [text=という].\n");
    assert_eq!(report.checked, 0);
    assert!(report.failures.is_empty());
}

#[test]
fn a_witness_whose_anchor_misses_the_sentinel_fails() {
    let report = verify_claims(&with_witness("これは|重要である。"));
    assert_eq!(
        report
            .failures
            .iter()
            .map(|failure| failure.kind)
            .collect::<Vec<_>>(),
        vec![ClaimFailureKind::WitnessMissedAnchor],
        "{:?}",
        report.failures
    );
}

#[test]
fn a_divergence_that_matches_the_anchor_fails() {
    let report = verify_claims(&with_divergence("これは重要である（田中|）。"));
    assert_eq!(
        report
            .failures
            .iter()
            .map(|failure| failure.kind)
            .collect::<Vec<_>>(),
        vec![ClaimFailureKind::DivergenceAgreed],
        "{:?}",
        report.failures
    );
}

#[test]
fn an_overstated_depth_is_rejected() {
    let report = verify_claims(&PUNCT_ANCHOR.replace("depth: 0", "depth: 42"));
    assert_eq!(
        report
            .failures
            .iter()
            .map(|failure| failure.kind)
            .collect::<Vec<_>>(),
        vec![
            ClaimFailureKind::WrongNestingDepth,
            ClaimFailureKind::WrongNestingDepth
        ],
        "{:?}",
        report.failures
    );
}

#[test]
fn a_divergence_that_does_not_nest_one_deeper_is_rejected() {
    let report = verify_claims(&with_divergence("これは重要である|（田中（改訂））。"));
    assert_eq!(
        report
            .failures
            .iter()
            .map(|failure| failure.kind)
            .collect::<Vec<_>>(),
        vec![ClaimFailureKind::WrongNestingDepth],
        "expected nesting depth 2 rather than 1: {:?}",
        report.failures
    );
}

#[test]
fn sibling_bracket_groups_nest_to_one() {
    let report = verify_claims(&with_divergence("これは重要である|（田中）（佐藤）。"));
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.checked, 2);
}

#[test]
fn an_unmatched_closer_does_not_nest() {
    let report = verify_claims(&with_witness("これは重要である|）。"));
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.checked, 2);
}

#[test]
fn a_sentinel_inside_a_token_is_rejected() {
    let report = verify_claims(&with_witness("これは重要であ|る。"));
    assert_eq!(
        report
            .failures
            .iter()
            .map(|failure| failure.kind)
            .collect::<Vec<_>>(),
        vec![ClaimFailureKind::SentinelSplitsAToken],
        "{:?}",
        report.failures
    );
}

#[test]
fn a_sentinel_at_the_sentence_end_is_the_final_boundary() {
    let report = verify_claims(&with_witness("これは重要である。|"));
    let failure = report.failures.first().expect("the witness fails");
    assert_eq!(failure.kind, ClaimFailureKind::WitnessMissedAnchor);
    assert_eq!(
        failure.detail, "anchor derived at token 5, sentinel at token 6",
        "token 6 of a 6-token sentence is the final boundary; `None` or a \
         split-token report would both be the wrong mistake"
    );
}

#[test]
fn a_failure_quotes_the_entry_with_its_sentinel() {
    let report = verify_claims(&with_witness("これは|重要である。"));
    let failure = report.failures.first().expect("the witness fails");
    assert_eq!(failure.entry, "これは|重要である。");
    assert_eq!(failure.anchor, "propositional_end");
    assert_eq!(
        failure.detail,
        "anchor derived at token 5, sentinel at token 2"
    );
}
