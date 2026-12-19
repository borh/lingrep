// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::string_slice)]

use lingrep_core::fsm::DiagnosticCode;

use crate::policy_helpers::{
    compile_errors, compile_warnings, matcher_for, published_records, tokens_with_orth,
};

#[test]
fn resolve_accepts_a_partition_argument() {
    matcher_for(
        "layer: \"S1\"\n\
         a := [text=あ].\n\
         layer: \"S2\"\n\
         b := [text=あ].\n\
         policy\n\
           resolve all partition: layer, rank: [longest, start, end, pattern].\n\
         end\n",
    );
}

#[test]
fn partition_on_a_non_resolve_verb_is_rejected_at_the_key() {
    const SOURCE: &str = "a := [text=あ].\n\
                          b := [text=い].\n\
                          policy\n\
                            exclude @a with: @b, relation: after, evidence: raw, partition: layer.\n\
                          end\n";
    let errors = compile_errors(SOURCE);
    let partition = errors
        .iter()
        .find(|held| held.code() == DiagnosticCode::PartitionOnNonResolve)
        .unwrap_or_else(|| panic!("expected PartitionOnNonResolve, got {errors:?}"));
    assert_eq!(
        &SOURCE[partition.location().byte_range()],
        "partition",
        "the diagnostic points at the partition key"
    );
}

#[test]
fn a_non_string_partition_value_is_rejected_at_the_definitions_key() {
    const SOURCE: &str = "layer: 3\n\
                          a := [text=あ].\n\
                          layer: \"S2\"\n\
                          b := [text=い].\n\
                          policy\n\
                            resolve all partition: layer, rank: [longest, start, end, pattern].\n\
                          end\n";
    let errors = compile_errors(SOURCE);
    let partition = errors
        .iter()
        .find(|held| held.code() == DiagnosticCode::PartitionKeyNotString)
        .unwrap_or_else(|| panic!("expected PartitionKeyNotString, got {errors:?}"));
    let range = partition.location().byte_range();
    assert_eq!(
        &SOURCE[range.clone()],
        "layer",
        "the diagnostic names the key whose value is wrong"
    );
    assert_eq!(
        range.start,
        SOURCE.find("layer: 3").expect("the annotation is present"),
        "the key pointed at is the one on the offending definition, not the \
         statement's"
    );
}

#[test]
fn an_unused_partition_key_warns_with_ineffective_policy() {
    let warnings = compile_warnings(
        "layer: \"S1\"\n\
         a := [text=あ].\n\
         layer: \"S2\"\n\
         b := [text=あ].\n\
         policy\n\
           resolve all partition: layr, rank: [longest, start, end, pattern].\n\
         end\n",
    );
    let inert = warnings
        .iter()
        .find(|held| held.code() == DiagnosticCode::IneffectivePolicy)
        .unwrap_or_else(|| panic!("expected an IneffectivePolicy warning, got {warnings:?}"));
    assert!(
        inert.message.contains("layr"),
        "the warning names the key: {}",
        inert.message
    );
}

#[test]
fn a_carried_partition_key_draws_no_warning() {
    let warnings = compile_warnings(
        "layer: \"S1\"\n\
         a := [text=あ].\n\
         layer: \"S2\"\n\
         b := [text=あ].\n\
         policy\n\
           resolve all partition: layer, rank: [longest, start, end, pattern].\n\
         end\n",
    );
    assert!(
        !warnings
            .iter()
            .any(|held| held.code() == DiagnosticCode::IneffectivePolicy),
        "a carried key adjudicates and is not inert: {warnings:?}"
    );
}

#[test]
fn different_classes_never_contest() {
    const PARTITIONED: &str = "layer: \"S1\"\n\
                               a := [text=あ].\n\
                               layer: \"S2\"\n\
                               b := [text=あ].\n\
                               policy\n\
                                 resolve all partition: layer, rank: [longest, start, end, pattern].\n\
                               end\n";
    const UNPARTITIONED: &str = "layer: \"S1\"\n\
                                 a := [text=あ].\n\
                                 layer: \"S2\"\n\
                                 b := [text=あ].\n\
                                 policy\n\
                                   resolve all rank: [longest, start, end, pattern].\n\
                                 end\n";
    let both = published_records(PARTITIONED, &["あ"]);
    assert_eq!(
        both.len(),
        2,
        "same span, different classes: neither contests the other — {both:?}"
    );
    let one = published_records(UNPARTITIONED, &["あ"]);
    assert_eq!(
        one.len(),
        1,
        "the unpartitioned control resolves the overlap to one record — {one:?}"
    );
}

#[test]
fn rank_selects_within_a_class_as_an_unpartitioned_resolve_does() {
    const PARTITIONED: &str = "layer: \"S1\"\n\
                               a1 := [text=あ] [text=い].\n\
                               layer: \"S1\"\n\
                               a2 := [text=い].\n\
                               policy\n\
                                 resolve all partition: layer, rank: [longest, start, end, pattern].\n\
                               end\n";
    const UNPARTITIONED: &str = "layer: \"S1\"\n\
                                 a1 := [text=あ] [text=い].\n\
                                 layer: \"S1\"\n\
                                 a2 := [text=い].\n\
                                 policy\n\
                                   resolve all rank: [longest, start, end, pattern].\n\
                                 end\n";
    let partitioned = published_records(PARTITIONED, &["あ", "い"]);
    let unpartitioned = published_records(UNPARTITIONED, &["あ", "い"]);
    assert_eq!(
        partitioned, unpartitioned,
        "one class partitions into itself, so the contest is unchanged"
    );
    assert_eq!(partitioned.len(), 1, "longest wins: {partitioned:?}");
    assert_eq!(partitioned[0].pattern, "a1");
}

#[test]
fn a_group_subject_partitioned_resolve_contests_per_class_within_the_subject() {
    const SOURCE: &str = "layer: \"S1\"\n\
                          groups: [\"g\"]\n\
                          a := [text=あ] [text=い].\n\
                          layer: \"S1\"\n\
                          groups: [\"g\"]\n\
                          a2 := [text=い].\n\
                          layer: \"S2\"\n\
                          groups: [\"g\"]\n\
                          b := [text=あ].\n\
                          layer: \"S1\"\n\
                          c := [text=あ] [text=い].\n\
                          policy\n\
                            resolve %g partition: layer, rank: [longest, start, end, pattern].\n\
                          end\n";
    let mut published: Vec<&str> = Vec::new();
    let records = published_records(SOURCE, &["あ", "い"]);
    for record in &records {
        published.push(record.pattern.as_str());
    }
    published.sort_unstable();
    assert_eq!(
        published,
        vec!["a", "b", "c"],
        "`a2` loses its class's contest; `b` and `c` are outside it — {records:?}"
    );
}

#[test]
fn a_non_string_value_outside_the_subject_compiles_clean() {
    matcher_for(
        "layer: \"S1\"\n\
         groups: [\"g\"]\n\
         a := [text=あ].\n\
         layer: 3\n\
         b := [text=い].\n\
         policy\n\
           resolve %g partition: layer, rank: [longest, start, end, pattern].\n\
         end\n",
    );
}

#[test]
fn a_keyless_record_traces_as_not_selected_by_a_partitioned_resolve() {
    use lingrep_core::fsm::policy_trace::{PolicyTrace, TracedOutcome};
    use lingrep_core::fsm::{PolicyStats, ProgramStats, apply_policy_records};

    use crate::policy_helpers::no_anchors;

    const SOURCE: &str = "layer: \"S1\"\n\
                          a := [text=あ].\n\
                          keyless := [text=あ].\n\
                          policy\n\
                            resolve all partition: layer, rank: [longest, start, end, pattern].\n\
                          end\n";
    let matcher = matcher_for(SOURCE);
    let tokens = tokens_with_orth(&["あ"]);
    let mut trace = PolicyTrace::with_capacity(8);
    apply_policy_records(
        matcher.catalog_policy(),
        &matcher.find_matches(&tokens),
        &tokens,
        &no_anchors(),
        &mut PolicyStats::default(),
        &mut ProgramStats::for_program(matcher.catalog_policy().program()),
        Some(&mut trace),
    )
    .expect("no anchor is declared");

    let keyless = trace
        .records()
        .iter()
        .find(|record| record.definition == "keyless")
        .expect("`keyless` is published");
    assert_eq!(
        keyless.decisions,
        vec![(0, TracedOutcome::NotSelected)],
        "no `layer`, no class, no contest"
    );
    let carried = trace
        .records()
        .iter()
        .find(|record| record.definition == "a")
        .expect("`a` is published");
    assert_eq!(
        carried.decisions,
        vec![(0, TracedOutcome::Kept)],
        "`a` is in class S1 and won its one-record contest"
    );
}

#[test]
fn a_definition_lacking_the_key_is_not_selected() {
    const SOURCE: &str = "layer: \"S1\"\n\
                          a := [text=あ].\n\
                          keyless := [text=あ].\n\
                          policy\n\
                            resolve all partition: layer, rank: [longest, start, end, pattern].\n\
                          end\n";
    let records = published_records(SOURCE, &["あ"]);
    assert_eq!(
        records.len(),
        2,
        "the keyless record flows past the statement untouched — {records:?}"
    );
}
