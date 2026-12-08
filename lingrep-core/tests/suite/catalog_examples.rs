// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(
    clippy::string_slice,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::exit,
    clippy::unchecked_time_subtraction,
    clippy::unwrap_used
)]
//! Every executable claim in every tracked catalog must hold against the
//! catalog that carries it.
//!
//! Two claim shapes, and both are run here: `examples:`/`counterexamples:` on
//! an emitting pattern, and an anchor's `max_nesting:` on the `exclude`
//! fragment it names. They have separate entry points in `lingrep-core`
//! because a compound value on a fragment cannot join a string-list table, and
//! separate tests here for the same reason — but the same reason for existing:
//! a claim nothing runs is prose that decays.
//!
//! The check existed for `sf-experimental.lx` alone, as a test in that
//! catalog's own file. Seven documented examples in `double-wo.lx` were
//! therefore unverified prose: nothing would have noticed had a refactor
//! stopped them matching.
//!
//! The catalog set is discovered, not listed. A named list would recreate the
//! same gap one level up: the four catalogs that hold no examples today would
//! be absent from it, and the first `examples:` added to one of them would go
//! unverified while this file went on saying "every tracked catalog".

use lingrep_core::fsm::{
    ClaimReport, CompileLimits, CompiledCatalog, ExampleFailureKind, ExampleReport, PatternSource,
    compile_catalog, verify_anchor_claims,
};
use lingrep_core::testing::catalogs::{CATALOG_PIN_HINT, tracked_catalog_sources};
use lingrep_core::testing::tokenize_japanese;

fn matcher_for(name: &str, text: &str) -> CompiledCatalog {
    compile_catalog(PatternSource::named(name, text), CompileLimits::default())
        .unwrap_or_else(|error| panic!("{name} must compile: {error}"))
        .matcher
}

fn report_for(name: &str, text: &str) -> ExampleReport {
    compile_catalog(PatternSource::named(name, text), CompileLimits::default())
        .unwrap_or_else(|error| panic!("{name} must compile: {error}"))
        .example_verifier(&|_| true)
        .expect("example matcher compiles")
        .verify(&tokenize_japanese, usize::MAX)
        .expect("example verification succeeds")
}

/// Every declared anchor's `max_nesting` claim, executed.
fn claims_for(name: &str, text: &str) -> ClaimReport {
    verify_anchor_claims(&matcher_for(name, text), &tokenize_japanese)
}

#[test]
fn every_tracked_catalog_example_matches_its_own_definition() {
    let mut failures = Vec::new();
    for (name, text) in tracked_catalog_sources() {
        for failure in report_for(&name, &text).failures {
            failures.push(format!(
                "{name}: {} ({:?}): {}",
                failure.definition, failure.kind, failure.example
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "documented claims the catalog contradicts:\n{}",
        failures.join("\n")
    );
}

#[test]
fn every_tracked_catalog_example_is_published() {
    let mut unpublished = Vec::new();
    for (name, text) in tracked_catalog_sources() {
        for failure in report_for(&name, &text).post_policy_failures {
            unpublished.push((name.clone(), failure.definition, failure.example));
        }
    }
    assert_eq!(unpublished, Vec::<(String, String, String)>::new());
}

/// An empty failure list is the same value whether every example passed or
/// none were found, so the number of executed entries is pinned per catalog.
///
/// The count is of entries, not `examples:` keys: one key can hold several
/// strings, and each string is tokenized and matched.
#[test]
fn the_verified_example_counts_are_what_the_catalogs_contain() {
    let counts = tracked_catalog_sources()
        .into_iter()
        .map(|(name, text)| format!("{name}: {}", report_for(&name, &text).checked))
        .collect::<Vec<_>>()
        .join("\n");
    insta::with_settings!({description => CATALOG_PIN_HINT}, {
        insta::assert_snapshot!(counts);
    });
}

/// The number of lines in `text` that open one of the annotation `keys`.
///
/// Read from the source text, not from the compiled catalog, so a regression
/// in how examples or anchors are collected cannot lower both sides of the
/// comparisons below.
fn declared_annotations(text: &str, keys: &[&str]) -> usize {
    text.lines()
        .filter(|line| {
            line.split_once(':')
                .is_some_and(|(key, _)| keys.contains(&key.trim()))
        })
        .count()
}

/// Asserts that every catalog declaring one of `keys` checks at least one entry
/// per declared key, and that at least one catalog declares one.
fn assert_declared_claims_are_checked(keys: &[&str], checked: impl Fn(&str, &str) -> usize) {
    let mut declaring = 0;
    let mut short = Vec::new();
    for (name, text) in tracked_catalog_sources() {
        let declared = declared_annotations(&text, keys);
        if declared == 0 {
            continue;
        }
        declaring += 1;
        let checked = checked(&name, &text);
        if checked < declared {
            short.push(format!(
                "{name}: {declared} {keys:?} keys, {checked} entries checked"
            ));
        }
    }
    assert!(declaring > 0, "no tracked catalog declares {keys:?}");
    assert!(
        short.is_empty(),
        "declared claims that were not checked:\n{}",
        short.join("\n")
    );
}

/// Unlike the snapshot above, `just repin-catalogs` cannot accept a catalog
/// whose declared examples stopped being found.
#[test]
fn every_declared_examples_key_has_a_checked_entry() {
    assert_declared_claims_are_checked(&["examples", "counterexamples"], |name, text| {
        report_for(name, text).checked
    });
}

#[test]
fn a_malformed_examples_key_is_a_failure_not_a_skip() {
    // `examples: "text"` and `examples: [42]` are annotations nothing can
    // execute. Skipping them silently reproduces exactly the failure mode this
    // whole tier exists to close: an unverifiable claim that reads as verified.
    for source in [
        "examples: \"not-a-list\"\np := [unidic.pos1=代名詞].\n",
        "examples: [42]\np := [unidic.pos1=代名詞].\n",
    ] {
        let report = report_for("malformed.lx", source);

        assert_eq!(report.checked, 0, "{source}");
        assert_eq!(report.failures.len(), 1, "{source}");
        assert_eq!(report.failures[0].kind, ExampleFailureKind::Malformed);
    }
}

#[test]
fn a_counterexample_that_matches_is_reported() {
    // A classifier's risk is concentrated in what it excludes, and a positive
    // example cannot express exclusion at all.
    let report = report_for(
        "counterexample.lx",
        "counterexamples: [\"これ\"]\np := [unidic.pos1=代名詞].\n",
    );

    assert_eq!(report.checked, 1);
    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert_eq!(report.failures[0].kind, ExampleFailureKind::UnexpectedMatch);
    assert_eq!(report.failures[0].example, "これ");
}

#[test]
fn a_counterexample_that_does_not_match_is_silent_but_still_counted() {
    // `checked` must include counterexamples. Otherwise a catalog whose risk
    // lives entirely in its exclusions reports zero claims checked while
    // verifying all of them, and the count stops meaning anything.
    let report = report_for(
        "counterexample.lx",
        "counterexamples: [\"これ\"]\np := [unidic.pos1=動詞].\n",
    );

    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(report.checked, 1);
}

#[test]
fn both_keys_on_one_definition_are_verified_and_counted_together() {
    let report = report_for(
        "both.lx",
        "examples: [\"これ\"]\ncounterexamples: [\"走る\"]\np := [unidic.pos1=代名詞].\n",
    );

    assert!(report.failures.is_empty(), "{report:?}");
    assert_eq!(report.checked, 2);
}

/// Two catalogs declare an anchor: `patterns/sf-experimental.lx` at depth 0
/// and the depth-2 recognizer in `lingrep-core/tests/fixtures/catalogs/apparatus-depth2.lx`.
/// `the_verified_nesting_claim_counts_are_what_the_catalogs_contain` is what
/// keeps a third from joining silently.
#[test]
fn every_tracked_catalog_nesting_claim_holds() {
    let mut failures = Vec::new();
    for (name, text) in tracked_catalog_sources() {
        for failure in claims_for(&name, &text).failures {
            failures.push(format!(
                "{name}: {} ({:?}): {} — {}",
                failure.anchor, failure.kind, failure.entry, failure.detail
            ));
        }
    }

    assert!(
        failures.is_empty(),
        "nesting claims the catalog contradicts:\n{}",
        failures.join("\n")
    );
}

/// The number of executed nesting-claim entries per catalog, pinned for the
/// same reason as the example counts.
///
/// The count is `witness` plus `divergence` entries, because it is entries that
/// get tokenized and executed. Counting anchors would report one claim verified
/// while executing any number of sentences, or none.
#[test]
fn the_verified_nesting_claim_counts_are_what_the_catalogs_contain() {
    let counts = tracked_catalog_sources()
        .into_iter()
        .map(|(name, text)| format!("{name}: {}", claims_for(&name, &text).checked))
        .collect::<Vec<_>>()
        .join("\n");
    insta::with_settings!({description => CATALOG_PIN_HINT}, {
        insta::assert_snapshot!(counts);
    });
}

/// Unlike the snapshot above, `just repin-catalogs` cannot accept a catalog
/// whose declared anchor claims stopped being found.
#[test]
fn every_declared_nesting_claim_has_a_checked_entry() {
    assert_declared_claims_are_checked(&["max_nesting"], |name, text| {
        claims_for(name, text).checked
    });
}

#[test]
fn relaxing_the_element_under_a_required_repetition_distinguishes_a_counterexample() {
    use lingrep_core::fsm::RelaxationOutcome;
    for body in ["[text=猫]+ [text=の]", "[text=猫]{2,} [text=の]"] {
        let output = compile_catalog(
            PatternSource::named("repeat.lx", &format!("p := {body}.")),
            CompileLimits::default(),
        )
        .expect("the fixture compiles");
        assert!(
            matches!(
                output.relax_definition("p", &tokenize_japanese("の")[..]),
                RelaxationOutcome::Distinguished { .. }
            ),
            "{body}"
        );
    }
}

#[test]
fn a_counterexample_no_single_relaxation_matches_is_vacuous() {
    use lingrep_core::fsm::RelaxationOutcome;
    let (name, text) = tracked_catalog_sources()
        .into_iter()
        .find(|(name, _)| name == "patterns/double-wo.lx")
        .expect("the catalog is tracked");
    let output = compile_catalog(PatternSource::named(&name, &text), CompileLimits::default())
        .expect("the catalog compiles");
    let relax = |sentence: &str| {
        output.relax_definition(
            "double_wo_exclude_directional_frame",
            &tokenize_japanese(sentence)[..],
        )
    };

    // The definition's own counterexample is one particle from its example.
    let RelaxationOutcome::Distinguished { by, .. } = relax("を上へ左手を下") else {
        panic!("a minimal pair matches under one relaxation");
    };
    assert_eq!(
        by.constraint,
        lingrep_core::fsm::RelaxedConstraint::AttributeTest {
            attribute: "unidic.orthbase".to_owned(),
            test: "=に".to_owned()
        }
    );

    // Its final token is a 動詞, which every anchor of the catalog excludes.
    let RelaxationOutcome::Vacuous { tried } = relax("をいずれ近いうちに実現を目指す")
    else {
        panic!("no single relaxation reaches this sentence");
    };
    assert!(!tried.is_empty());
}

#[test]
fn a_fragment_verifier_binds_only_its_reachable_attributes_and_emits_no_records() {
    use lingrep_core::token_match::{AttributeKey, AttributeKind, SchemaAttribute, TokenSchema};

    let source = r#"
fragment helper := [demo.target=猫].
examples: ["猫"]
fragment focus := @helper.
fragment unrelated := followed_by([demo.unrelated=犬]) 犬.
public := 猫.
"#;
    let output = compile_catalog(
        PatternSource::named("claims.lx", source),
        CompileLimits::default(),
    )
    .unwrap();
    let selected = |name: &str| name == "focus";
    let verifier = output.example_verifier(&selected).unwrap();
    let schema =
        TokenSchema::new([SchemaAttribute::new("text", AttributeKind::Scalar).unwrap()]).unwrap();
    let unavailable = verifier
        .unavailable_attributes(&schema, std::iter::empty())
        .unwrap();
    assert_eq!(
        unavailable
            .iter()
            .map(AttributeKey::as_str)
            .collect::<Vec<_>>(),
        ["demo.target"]
    );
    let tokens = tokenize_japanese("猫");
    let reference = matcher_for("reference.lx", "public := 猫.");
    assert_eq!(
        output.matcher.find_matches(&tokens),
        reference.find_matches(&tokens)
    );
}
