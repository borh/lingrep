//! Compilation, static-rule, and catalog-ownership tests for ordered policy programs.

// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::unwrap_used,
    clippy::expect_used
)]

use lingrep_core::fsm::policy_program::BoundOp;
use lingrep_core::fsm::{
    CompileLimits, CompileOutput, DiagnosticSeverity, PatternSource, compile_catalog,
};

fn compile(source: &str) -> CompileOutput {
    compile_catalog(
        PatternSource::named("t.lx", source),
        CompileLimits::default(),
    )
    .unwrap_or_else(|error| panic!("must compile: {error}"))
}

fn rejection(source: &str) -> String {
    match compile_catalog(
        PatternSource::named("t.lx", source),
        CompileLimits::default(),
    ) {
        Ok(_) => panic!("must be rejected: {source}"),
        Err(error) => error.to_string(),
    }
}

const DEFS: &str = "a := [text=あ].\nfragment N := [text=ぬ].\n";

#[test]
fn a_policy_block_lowers_to_ordered_operations() {
    let output = compile(&format!(
        "{DEFS}policy\n  \
         resolve all rank: [longest, start, end, pattern].\n  \
         exclude @a with: @N, relation: after, evidence: raw.\n\
         end\n"
    ));
    let ops = &output.matcher.catalog_policy().program().ops;
    assert_eq!(ops.len(), 2);
    assert!(matches!(ops[0], BoundOp::Resolve { .. }));
    assert!(matches!(ops[1], BoundOp::Associate { .. }));
}

#[test]
fn authored_order_is_preserved_because_it_is_semantic() {
    let output = compile(&format!(
        "{DEFS}policy\n  \
         exclude @a with: @N, relation: after, evidence: raw.\n  \
         resolve all rank: [longest, start, end, pattern].\n\
         end\n"
    ));
    let ops = &output.matcher.catalog_policy().program().ops;
    assert!(
        matches!(ops[0], BoundOp::Associate { .. }),
        "the exclude was authored first"
    );
}

#[test]
fn a_definition_named_for_a_verb_still_compiles() {
    let output = compile("resolve := [text=あ].");
    assert!(output.matcher.patterns().contains_key("resolve"));
}

#[test]
fn a_catalog_without_a_policy_block_has_an_empty_program() {
    let output = compile("a := [text=あ].");
    assert!(output.matcher.catalog_policy().program().ops.is_empty());
}

#[test]
fn a_quoted_string_in_an_enum_position_names_the_bare_spelling() {
    let message = rejection(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: \"after\", evidence: raw.\nend\n"
    ));
    assert!(
        message.contains("relation: after"),
        "expected bare spelling in diagnostic: {message}"
    );
}

#[test]
fn an_enum_outside_its_domain_is_rejected_with_a_suggestion() {
    let message = rejection(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: aftr, evidence: raw.\nend\n"
    ));
    assert!(
        message.contains("did you mean `after`"),
        "expected suggestion in diagnostic: {message}"
    );
}

#[test]
fn an_association_without_evidence_is_rejected() {
    let message = rejection(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: after.\nend\n"
    ));
    assert!(message.contains("evidence"), "{message}");
}

#[test]
fn an_unknown_argument_key_is_rejected_with_a_suggestion() {
    let message = rejection(&format!(
        "{DEFS}policy\n  exclude @a wth: @N, relation: after, evidence: raw.\nend\n"
    ));
    assert!(
        message.contains("did you mean `with:`"),
        "expected key suggestion in diagnostic: {message}"
    );
}

#[test]
fn a_duplicate_argument_key_is_rejected() {
    let message = rejection(&format!(
        "{DEFS}policy\n  exclude @a with: @N, with: @N, relation: after, evidence: raw.\nend\n"
    ));
    assert!(message.contains("with"), "{message}");
}

#[test]
fn an_unresolved_subject_is_rejected_naming_it() {
    let message = rejection(&format!(
        "{DEFS}policy\n  resolve @missing rank: [longest, start, end, pattern].\nend\n"
    ));
    assert!(message.contains("missing"), "{message}");
}

#[test]
fn an_unresolved_group_is_rejected_naming_it() {
    let message = rejection(&format!(
        "{DEFS}policy\n  resolve %nope rank: [longest, start, end, pattern].\nend\n"
    ));
    assert!(message.contains("nope"), "{message}");
}

#[test]
fn one_statement_reports_both_of_its_unresolved_names() {
    let message = rejection(
        "a := [text=あ].\npolicy\n  \
         exclude @nosubject with: @nooperand, relation: after, evidence: raw.\nend\n",
    );
    assert!(message.contains("nosubject"), "{message}");
    assert!(message.contains("nooperand"), "{message}");
}

#[test]
fn a_fragment_operand_forces_raw_evidence() {
    let message = rejection(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: after, evidence: current.\nend\n"
    ));
    assert!(
        message.contains("fragment") || message.contains("survivor"),
        "a fragment has no survivor lifecycle: {message}"
    );
}

#[test]
fn detach_rejects_a_relation_naming_no_detachable_region() {
    let message = rejection(&format!(
        "{DEFS}policy\n  detach @a with: @N, relation: within, evidence: raw.\nend\n"
    ));
    assert!(message.contains("within"), "{message}");
}

#[test]
fn a_non_total_rank_is_rejected() {
    let message = rejection("a := [text=あ].\npolicy\n  resolve all rank: [longest].\nend\n");
    assert!(message.contains("total"), "{message}");
}

#[test]
fn an_incomplete_rank_without_end_and_pattern_is_rejected() {
    let message =
        rejection("a := [text=あ].\npolicy\n  resolve all rank: [longest, start].\nend\n");
    assert!(message.contains("total"), "{message}");
}

#[test]
fn a_duplicate_rank_criterion_is_rejected() {
    let message = rejection(
        "a := [text=あ].\npolicy\n  \
         resolve all rank: [longest, longest, start, end, pattern].\nend\n",
    );
    assert!(message.contains("longest"), "{message}");
}

#[test]
fn longest_with_shortest_is_rejected() {
    let message = rejection(
        "a := [text=あ].\npolicy\n  \
         resolve all rank: [longest, shortest, start, end, pattern].\nend\n",
    );
    assert!(message.contains("shortest"), "{message}");
}

#[test]
fn a_criterion_after_pattern_is_rejected_as_unreachable() {
    let message = rejection(
        "a := [text=\u{3042}].\npolicy\n  \
         resolve all rank: [start, end, pattern, longest].\nend\n",
    );
    assert!(
        message.contains("after `pattern`"),
        "expected unreachable-criterion diagnostic: {message}"
    );
}

#[test]
fn a_total_rank_compiles() {
    let output = compile(
        "a := [text=あ].\npolicy\n  \
         resolve all rank: [longest, priority_order, start, end, pattern].\nend\n",
    );
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 1);
}

use lingrep_core::fsm::FsmBuilder;

const POLICY_ONLY: &str = "policy\n  resolve all rank: [longest, start, end, pattern].\nend\n";

#[test]
fn a_policy_only_document_is_legal() {
    let mut builder = FsmBuilder::new();
    builder
        .add_definition(PatternSource::named("a.lx", "a := [text=あ]."))
        .expect("registers");
    builder
        .add_document(PatternSource::named("p.lx", POLICY_ONLY))
        .expect("policy-only is legal");
    let output = builder.build().expect("builds");
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 1);
}

#[test]
fn a_second_policy_block_is_rejected_at_build_naming_both_locations() {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named("first.lx", POLICY_ONLY))
        .expect("first registers");
    builder
        .add_document(PatternSource::named("second.lx", POLICY_ONLY))
        .expect("second registers before catalog build");
    let message = match builder.build() {
        Ok(_) => panic!("two blocks must be rejected"),
        Err(error) => error.to_string(),
    };
    assert!(message.contains("first.lx"), "names the earlier: {message}");
    assert!(message.contains("second.lx"), "names the later: {message}");
}

fn semantics(program: &lingrep_core::fsm::policy_program::BoundProgram) -> Vec<String> {
    program
        .ops
        .iter()
        .map(|op| match op {
            BoundOp::Resolve { subject, rank, .. } => format!("resolve {subject:?} {rank:?}"),
            BoundOp::Associate {
                effect,
                subject,
                operand,
                relation,
                evidence,
                ..
            } => format!("{effect:?} {subject:?} {operand:?} {relation:?} {evidence:?}"),
            BoundOp::Admit {
                subject,
                terminal,
                anchor,
                ..
            } => format!("admit {subject:?} {terminal:?} {anchor}"),
        })
        .collect()
}

#[test]
fn one_document_equals_its_definitions_plus_a_policy_only_document() {
    let whole = "a := [text=あ].\nb := [text=い].\n\
                 policy\n  resolve all rank: [longest, start, end, pattern].\nend\n";
    let from_document = compile(whole);

    let mut builder = FsmBuilder::new();
    builder
        .add_definition(PatternSource::named("a.lx", "a := [text=あ]."))
        .expect("a");
    builder
        .add_definition(PatternSource::named("b.lx", "b := [text=い]."))
        .expect("b");
    builder
        .add_document(PatternSource::named("p.lx", POLICY_ONLY))
        .expect("policy");
    let incremental = builder.build().expect("builds");

    assert_eq!(
        semantics(from_document.matcher.catalog_policy().program()),
        semantics(incremental.matcher.catalog_policy().program()),
        "whole-document and incremental assembly must match"
    );
}

#[test]
fn a_document_carrying_both_definitions_and_a_policy_block_keeps_both() {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named(
            "both.lx",
            "a := [text=\u{3042}].\nb := [text=\u{3044}].\npolicy\n  \
             resolve all rank: [longest, start, end, pattern].\nend\n",
        ))
        .expect("registers");
    let output = builder.build().expect("builds");
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 1);
    assert_eq!(output.matcher.patterns().len(), 2, "and both definitions");
}

#[test]
fn a_diagnostic_about_an_operation_names_the_document_that_declared_it() {
    let mut builder = FsmBuilder::new();
    builder
        .add_definition(PatternSource::named("defs.lx", "a := [text=あ]."))
        .expect("a");
    builder
        .add_document(PatternSource::named(
            "policy.lx",
            "policy\n  resolve @missing rank: [longest, start, end, pattern].\nend\n",
        ))
        .expect("registers");
    let error = match builder.build() {
        Ok(_) => panic!("unresolved subject must be rejected"),
        Err(error) => error,
    };
    let named: Vec<&str> = error
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.location().source_name())
        .collect();
    assert_eq!(
        named,
        vec!["policy.lx"],
        "diagnostic must identify the document containing the statement"
    );
}

fn hidden_names(output: &CompileOutput) -> Vec<&str> {
    output
        .matcher
        .catalog_policy()
        .hidden()
        .keys()
        .map(compact_str::CompactString::as_str)
        .collect()
}

#[test]
fn a_program_fragment_operand_gets_an_evidence_emitter() {
    let output = compile(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: after, evidence: raw.\nend\n"
    ));
    assert_eq!(
        hidden_names(&output),
        vec!["__policy__N"],
        "the operand requires raw evidence"
    );
}

#[test]
fn a_synthesized_emitter_is_never_published() {
    let output = compile(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: after, evidence: raw.\nend\n"
    ));
    assert!(
        output
            .matcher
            .patterns()
            .keys()
            .all(|name| !name.starts_with("__policy__")),
        "evidence is never public"
    );
}

#[test]
fn a_fragment_member_of_an_operand_group_also_gets_evidence() {
    let output = compile(
        "a := [text=あ].\ngroups: [\"ev\"]\nfragment N := [text=ぬ].\n\
         policy\n  exclude @a with: %ev, relation: after, evidence: raw.\nend\n",
    );
    assert_eq!(
        hidden_names(&output),
        vec!["__policy__N"],
        "group members require evidence too"
    );
}

#[test]
fn synthesis_does_not_shift_a_def_id() {
    let with_evidence = compile(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: after, evidence: raw.\nend\n"
    ));
    let without = compile(&format!(
        "{DEFS}policy\n  resolve @a rank: [longest, start, end, pattern].\nend\n"
    ));
    assert_eq!(
        with_evidence.matcher.catalog_policy().program().ops[0].subject(),
        without.matcher.catalog_policy().program().ops[0].subject(),
        "`@a` is the same definition in both",
    );
}

#[test]
fn a_policy_only_catalog_reaches_the_publication_seam() {
    let output = compile(&format!(
        "{DEFS}policy\n  exclude @a with: @N, relation: after, evidence: raw.\nend\n"
    ));
    assert!(
        output.matcher.catalog_policy().declared(),
        "a policy program must mark the catalog policy as declared"
    );
}

#[test]
fn a_single_edge_detach_requires_no_width_proof() {
    let output = compile(
        "a := [text=あ] [text=い].\nfragment WIDE := [text=あ] [text=い] [text=う].\n\
         policy\n  detach @a with: @WIDE, relation: at_end, evidence: raw.\nend\n",
    );
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 1);
}

#[test]
fn opposite_edge_detaches_carry_the_cumulative_obligation() {
    let message = rejection(
        "a := [text=あ] [text=い].\nfragment WIDE := [text=あ] [text=い] [text=う].\n\
         policy\n  \
         detach @a with: @WIDE, relation: at_start, evidence: raw.\n  \
         detach @a with: @WIDE, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("detach"), "{message}");
    assert!(message.contains("empty"), "{message}");
}

#[test]
fn opposite_edge_detaches_that_cannot_meet_are_admitted() {
    let output = compile(
        "a := [text=あ] [text=い] [text=う] [text=え] [text=お].\n\
         fragment HEAD := [text=あ].\nfragment TAIL := [text=お].\n\
         policy\n  \
         detach @a with: @HEAD, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 2);
}

#[test]
fn an_unbounded_operand_rejects_an_opposite_edge_pair_immediately() {
    let message = rejection(
        "a := [text=あ] [text=い] [text=う] [text=え] [text=お].\n\
         fragment HEAD := [text=あ].\nfragment TAIL := [text=お]+.\n\
         policy\n  \
         detach @a with: @HEAD, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("detach"), "{message}");
}

#[test]
fn opposite_edge_obligations_are_found_across_different_subject_spellings() {
    let message = rejection(
        "a := [text=あ] [text=い].\nfragment WIDE := [text=あ] [text=い] [text=う].\n\
         policy\n  \
         detach all with: @WIDE, relation: at_start, evidence: raw.\n  \
         detach @a  with: @WIDE, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("detach"), "{message}");
    assert!(message.contains("empty"), "{message}");
}

#[test]
fn two_detaches_on_one_edge_do_not_accumulate() {
    let output = compile(
        "a := [text=あ] [text=い] [text=う] [text=え] [text=お].\n\
         fragment HEAD := [text=あ] [text=い].\nfragment ALSO := [text=あ] [text=い].\n\
         fragment TAIL := [text=お].\n\
         policy\n  \
         detach @a with: @HEAD, relation: at_start, evidence: raw.\n  \
         detach @a with: @ALSO, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 3);
}

#[test]
fn an_operand_using_same_as_counts_the_repeated_tokens() {
    let message = rejection(
        "a := [text=あ] [text=い] [text=う].\n\
         fragment TWICE := (?<x> []) same_as($x).\nfragment TAIL := [text=う].\n\
         policy\n  \
         detach @a with: @TWICE, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("empty"), "{message}");
}

#[test]
fn an_operand_whose_width_overflows_is_unbounded() {
    let message = rejection(
        "a := [text=あ] [text=い].\n\
         fragment HUGE := ([]{9223372036854775808}){2}.\nfragment TAIL := [text=い].\n\
         policy\n  \
         detach @a with: @HUGE, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("unbounded width"), "{message}");
}

#[test]
fn a_lexicon_operand_is_unbounded() {
    let message = rejection(
        "a := [text=あ] [text=い].\n\
         lexicon L by [text] := {\"あ\"}.\nfragment TAIL := [text=い].\n\
         policy\n  \
         detach @a with: @L, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("unbounded width"), "{message}");
}

#[test]
fn operands_that_exactly_consume_the_record_are_rejected() {
    let message = rejection(
        "a := [text=あ] [text=い].\n\
         fragment HEAD := [text=あ].\nfragment TAIL := [text=い].\n\
         policy\n  \
         detach @a with: @HEAD, relation: at_start, evidence: raw.\n  \
         detach @a with: @TAIL, relation: at_end, evidence: raw.\nend\n",
    );
    assert!(message.contains("empty"), "{message}");
}

const VERBS: &[&str] = &["resolve", "exclude", "require", "detach", "admit", "resolv"];

const SUBJECTS: &[&str] = &["all", "@a", "@N", "%g", "@absent", "%absent", "al"];

const ARGUMENTS: &[&str] = &[
    "rank: [longest, start, end, pattern]",
    "rank: [longest]",
    "rank: [longest, start, end, patern]",
    "rank: 3",
    "rnk: [longest, start, end, pattern]",
    "with: @N",
    "with: %g",
    "with: all",
    "relation: at_start",
    "relation: at_end",
    "relation: atstart",
    "relation: [at_start]",
    "evidence: raw",
    "evidence: current",
    "evidence: rawe",
    "terminal: {exact: true, anchor: propositional_end}",
    "terminal: {within: 2, anchor: nowhere}",
    "terminal: true",
];

const DIFFERENTIAL_DEFS: &str = r#"
anchor: {name: "propositional_end", exclude: "TRAILING_APPARATUS"}
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment TRAILING_APPARATUS := [upos=PUNCT]+.

groups: ["g"]
a := [text=あ].
groups: ["g"]
fragment N := [text=ぬ].
"#;

proptest::proptest! {
    #[test]
    fn every_generated_statement_lowers_or_is_rejected(
        verb in proptest::sample::select(VERBS),
        subject in proptest::sample::select(SUBJECTS),
        arguments in proptest::collection::vec(proptest::sample::select(ARGUMENTS), 0..4),
    ) {
        let statement = if arguments.is_empty() {
            format!("{verb} {subject}.")
        } else {
            format!("{verb} {subject} {}.", arguments.join(", "))
        };
        let source = format!("{DIFFERENTIAL_DEFS}\npolicy\n  {statement}\nend\n");

        match compile_catalog(PatternSource::named("t.lx", &source), CompileLimits::default()) {
            Ok(output) => proptest::prop_assert_eq!(
                output.matcher.catalog_policy().program().ops.len(),
                1,
                "one statement lowers to one operation: {}",
                statement
            ),
            Err(error) => proptest::prop_assert!(
                !error.diagnostics.is_empty(),
                "a rejection must include a diagnostic: {}",
                statement
            ),
        }
    }
}

fn warnings(source: &str) -> Vec<String> {
    compile_catalog(
        PatternSource::named("t.lx", source),
        CompileLimits::default(),
    )
    .unwrap_or_else(|error| panic!("must compile: {error}"))
    .diagnostics
    .into_iter()
    .filter(|diagnostic| diagnostic.severity() == DiagnosticSeverity::Warning)
    .map(|diagnostic| diagnostic.message)
    .collect()
}

fn warns_inert(source: &str) -> bool {
    warnings(source)
        .iter()
        .any(|message| message.contains("can never affect a record"))
}

#[test]
fn a_group_holding_only_fragments_selects_nothing_and_warns() {
    let source = "groups: [\"helpers\"]\nfragment ONE := [text=あ].\n\
                  groups: [\"helpers\"]\nfragment TWO := [text=い].\n\
                  a := [text=う] @ONE @TWO.\n\
                  policy\n  resolve %helpers rank: [longest, start, end, pattern].\nend\n";
    assert!(warns_inert(source), "got {:?}", warnings(source));
}

#[test]
fn a_group_with_one_publishable_member_does_not_warn() {
    let source = "groups: [\"helpers\"]\nfragment ONE := [text=あ].\n\
                  groups: [\"helpers\"]\nb := [text=い].\n\
                  a := [text=う] @ONE.\n\
                  policy\n  resolve %helpers rank: [longest, start, end, pattern].\nend\n";
    assert!(!warns_inert(source), "got {:?}", warnings(source));
}

#[test]
fn a_fragment_subject_warns_by_the_same_rule() {
    let source = "fragment N := [text=あ].\na := [text=う] @N.\n\
                  policy\n  resolve @N rank: [longest, start, end, pattern].\nend\n";
    assert!(warns_inert(source), "got {:?}", warnings(source));
}

#[test]
fn all_warns_when_the_catalog_declares_no_publishable_pattern() {
    let source = "fragment N := [text=あ].\n\
                  policy\n  resolve all rank: [longest, start, end, pattern].\nend\n";
    assert!(warns_inert(source), "got {:?}", warnings(source));
}

#[test]
fn an_inert_statement_still_compiles_and_still_lowers() {
    let output = compile(
        "fragment N := [text=あ].\na := [text=う] @N.\n\
         policy\n  resolve @N rank: [longest, start, end, pattern].\nend\n",
    );
    assert_eq!(output.matcher.catalog_policy().program().ops.len(), 1);
}

fn rejections(source: &str) -> Vec<String> {
    match compile_catalog(
        PatternSource::named("t.lx", source),
        CompileLimits::default(),
    ) {
        Ok(_) => panic!("must be rejected: {source}"),
        Err(error) => error
            .diagnostics
            .into_iter()
            .map(|diagnostic| diagnostic.message)
            .collect(),
    }
}

#[test]
fn two_malformed_values_in_one_statement_are_reported_together() {
    let messages = rejections(&format!(
        "{DEFS}policy\n           exclude @a with: @N, relation: sideways, evidence: hearsay.\nend\n"
    ));
    assert!(
        messages.iter().any(|message| message.contains("sideways"))
            && messages.iter().any(|message| message.contains("hearsay")),
        "both invalid values must be reported: {messages:?}"
    );
}

#[test]
fn two_missing_keys_in_one_statement_are_reported_together() {
    let messages = rejections(&format!("{DEFS}policy\n  exclude @a with: @N.\nend\n"));
    assert!(
        messages
            .iter()
            .any(|message| message.contains("`relation:`"))
            && messages
                .iter()
                .any(|message| message.contains("`evidence:`")),
        "both missing keys must be reported together: {messages:?}"
    );
}

#[test]
fn an_unknown_argument_key_is_reported_without_its_consequences() {
    let messages = rejections(&format!(
        "{DEFS}policy\n           exclude @a with: @N, realtion: within, evidence: raw.\nend\n"
    ));
    assert!(
        messages.iter().any(|message| message.contains("realtion")),
        "got {messages:?}"
    );
    assert!(
        !messages
            .iter()
            .any(|message| message.contains("declares no `relation:`")),
        "missing `relation:` must not be reported alongside unknown key `realtion`: {messages:?}"
    );
}

#[test]
fn a_bad_value_in_one_statement_does_not_hide_the_next_statements() {
    let messages = rejections(&format!(
        "{DEFS}policy\n           exclude @a with: @N, relation: sideways, evidence: raw.\n           require @a with: @N, relation: backwards, evidence: raw.\nend\n"
    ));
    assert!(
        messages.iter().any(|message| message.contains("sideways"))
            && messages.iter().any(|message| message.contains("backwards")),
        "got {messages:?}"
    );
}
