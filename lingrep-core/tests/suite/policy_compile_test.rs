#![allow(clippy::string_slice, clippy::panic)]

use crate::policy_helpers::{
    PUNCT_ANCHOR, catalog_policy_for, compile_errors, compile_warnings, matcher_for,
    punct_anchor_matcher, punct_anchor_with_distance, punct_anchor_with_terminal,
    sym_anchor_matcher, tokens_with_pos,
};
use compact_str::CompactString;
use lingrep_core::fsm::{
    AnchorSetDigest, CompileLimits, DiagnosticCode, DiagnosticSeverity, Match, PatternSource,
    Terminal, compile_catalog,
};
use lingrep_core::testing::token;
use lingrep_core::token_match::TokenAttributeIndex;

pub(crate) fn compile(
    text: &str,
) -> Result<lingrep_core::fsm::CompileOutput, lingrep_core::fsm::CompileError> {
    compile_catalog(
        PatternSource::named("test.lx", text),
        CompileLimits::default(),
    )
}

fn compile_err(text: &str, why: &str) -> lingrep_core::fsm::CompileError {
    match compile(text) {
        Ok(_) => panic!("expected compilation to fail: {why}"),
        Err(error) => error,
    }
}

#[test]
fn a_policy_value_diagnostic_points_at_its_own_key() {
    const SOURCE: &str = "output_name: \"published\"\npriority_order: \"yes\"\nbad := [text=a].\n";
    let error = match compile_catalog(
        PatternSource::named("t.lx", SOURCE),
        CompileLimits::default(),
    ) {
        Ok(_) => panic!("a value the engine cannot use is fatal"),
        Err(error) => error,
    };
    let range = error.diagnostics[0].location().byte_range();
    assert_eq!(
        &SOURCE[range.clone()],
        "priority_order",
        "the diagnostic span covers the invalid key"
    );
    assert!(
        range.start > SOURCE.find("output_name").expect("first key present"),
        "the offending key is reported, not the first key on the definition"
    );
    assert!(
        range.end < SOURCE.find("bad :=").expect("definition present"),
        "the key is reported, not the definition it annotates"
    );
}

#[test]
fn a_whole_definition_defect_still_points_at_the_definition() {
    const SOURCE: &str = "output_name: \"published\"\nfragment f := [text=a].\n";
    let output = compile_catalog(
        PatternSource::named("t.lx", SOURCE),
        CompileLimits::default(),
    )
    .expect("a fragment declaring policy is a warning, not an error");
    let warning = output
        .diagnostics
        .iter()
        .find(|d| d.code() == DiagnosticCode::IneffectivePolicy)
        .expect("a fragment declaring policy is reported");
    let range = warning.location().byte_range();
    assert!(
        range.start >= SOURCE.find("fragment f").expect("definition present"),
        "the definition is the subject, so the definition is the span"
    );
}

#[test]
fn a_declared_policy_reaches_the_compiled_matcher() {
    let output = compile(
        r#"
output_name: "published"
priority_order: 2
renamed := [text=a].
"#,
    )
    .expect("catalog compiles");

    let policy = output.matcher.catalog_policy();
    assert!(policy.declared());
    let entry = policy.get("renamed").expect("renamed declares policy");
    assert_eq!(entry.output_name.as_deref(), Some("published"));
    assert_eq!(entry.priority_order, Some(2));
}

#[test]
fn a_policy_reference_to_no_definition_fails_compilation() {
    let error = compile_err(
        "dangling := [text=a].\n\
         policy\n  exclude @dangling with: @missing, relation: within, evidence: raw.\nend\n",
        "an unresolvable policy reference is fatal",
    );

    let diagnostic = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::UndefinedReference)
        .expect("reported as an undefined reference");
    assert!(
        diagnostic.message.contains("missing"),
        "the message must include the missing operand: {}",
        diagnostic.message
    );
}

#[test]
fn a_malformed_policy_value_fails_compilation() {
    let error = compile_err(
        r#"
priority_order: "yes"
bad := [text=a].
"#,
        "a value the engine cannot use is fatal",
    );
    assert!(
        error
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code() == DiagnosticCode::InvalidPolicyValue),
        "{:#?}",
        error.diagnostics
    );
}

#[test]
fn a_suspected_typo_warns_without_failing() {
    let output = compile(
        r#"
output_namme: "x"
typo := [text=a].
"#,
    )
    .expect("a suspected typo is not fatal");

    let warning = output
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::SuspiciousPolicyKey)
        .expect("the typo is reported");
    assert_eq!(warning.severity(), DiagnosticSeverity::Warning);
    assert!(
        warning.message.contains("output_namme") && warning.message.contains("output_name"),
        "{}",
        warning.message
    );
    assert!(!output.matcher.catalog_policy().declared());
}

#[test]
fn the_synthesis_namespace_is_not_authorable() {
    let error = compile_err(
        "__policy__collide := [text=a].",
        "the reserved prefix must be rejected in source",
    );
    assert!(
        error
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code() == DiagnosticCode::ReservedName),
        "{:#?}",
        error.diagnostics
    );
}

#[test]
fn a_fragment_reference_synthesizes_an_emitter_that_matches_but_is_not_published() {
    let output = compile(
        r#"
fragment citation := [text=引用].

cited := [text=論] @citation.

policy
  detach @cited with: @citation, relation: at_end, evidence: raw.
end
"#,
    )
    .expect("catalog compiles");

    let policy = output.matcher.catalog_policy();
    assert_eq!(
        policy
            .hidden()
            .iter()
            .map(|(hidden, fragment)| (hidden.as_str(), fragment.as_str()))
            .collect::<Vec<_>>(),
        [("__policy__citation", "citation")]
    );

    let published: Vec<&str> = output
        .matcher
        .patterns()
        .keys()
        .map(CompactString::as_str)
        .collect();
    assert!(
        !published.iter().any(|name| name.starts_with("__policy__")),
        "the synthesized emitter must not reach the public catalog: {published:?}"
    );
    assert!(
        published.contains(&"cited"),
        "the researcher's own pattern is still published: {published:?}"
    );

    let tokens = [token("論"), token("引用")];
    let matches = output.matcher.find_matches(&tokens);
    let synthesized: Vec<&Match> = matches
        .iter()
        .filter(|found| found.pattern == "__policy__citation")
        .collect();
    assert_eq!(
        synthesized.len(),
        1,
        "the synthesized emitter must produce the fragment's match: {matches:#?}"
    );
    assert_eq!((synthesized[0].start, synthesized[0].end), (1, 2));
}

#[test]
fn find_published_matches_applies_policy_where_find_matches_does_not() {
    let output = compile(
        r#"
fragment citation := [text=引用].

cited := [text=論] [text=引用].

policy
  detach @cited with: @citation, relation: at_end, evidence: raw.
end
"#,
    )
    .expect("catalog compiles");

    let tokens = [token("論"), token("引用")];

    let raw = output.matcher.find_matches(&tokens);
    assert!(
        raw.iter()
            .any(|found| found.pattern == "__policy__citation"),
        "the canonical stream carries the evidence record: {raw:#?}"
    );

    let published = output
        .matcher
        .try_find_published_matches(&tokens)
        .expect("this catalog declares no anchor");
    assert!(
        !published
            .iter()
            .any(|found| found.pattern.starts_with("__policy__")),
        "no synthesized record may reach a published stream: {published:#?}"
    );
    let cited: Vec<&Match> = published
        .iter()
        .filter(|found| found.pattern == "cited")
        .collect();
    assert_eq!(
        cited.len(),
        1,
        "the researcher's match survives: {published:#?}"
    );
    assert_eq!(
        (cited[0].start, cited[0].end),
        (0, 1),
        "the declared detach trimmed the span"
    );
}

#[test]
fn find_published_matches_equals_find_matches_without_a_declaration() {
    let output = compile("plain := [text=論].").expect("catalog compiles");
    let tokens = [token("論")];

    assert_eq!(
        output
            .matcher
            .try_find_published_matches(&tokens)
            .expect("this catalog declares no anchor"),
        output.matcher.find_matches(&tokens)
    );
}

#[test]
fn a_referenced_pattern_synthesizes_nothing() {
    let output = compile(
        r#"
pattern aside := [text=注].
pattern prose := [text=文].

policy
  exclude @prose with: @aside, relation: within, evidence: raw.
end
"#,
    )
    .expect("catalog compiles");
    assert!(
        output.matcher.catalog_policy().hidden().is_empty(),
        "{:#?}",
        output.matcher.catalog_policy()
    );
}

#[test]
fn one_fragment_referenced_twice_is_synthesized_once() {
    let output = compile(
        r#"
fragment copula := [lemma=だ].

first := [text=a] @copula.
second := [text=b].

policy
  detach @first with: @copula, relation: at_end, evidence: raw.
  exclude @second with: @copula, relation: within, evidence: raw.
end
"#,
    )
    .expect("catalog compiles");
    assert_eq!(output.matcher.catalog_policy().hidden().len(), 1);
}

#[test]
fn a_catalog_declaring_no_policy_is_untouched() {
    let sources = lingrep_core::testing::catalogs::tracked_catalog_sources();
    let (_, text) = sources
        .iter()
        .find(|(path, _)| path == "patterns/discourse/sentence-final-expressions.lx")
        .expect("patterns/discourse/sentence-final-expressions.lx is tracked");

    let output = compile_catalog(
        PatternSource::named("patterns/discourse/sentence-final-expressions.lx", text),
        CompileLimits::default(),
    )
    .expect("patterns/discourse/sentence-final-expressions.lx compiles");

    assert!(
        !output.matcher.catalog_policy().declared(),
        "patterns/discourse/sentence-final-expressions.lx declares no result policy: {:#?}",
        output.matcher.catalog_policy()
    );
    assert!(
        output.matcher.catalog_policy().hidden().is_empty(),
        "a catalog with no policy synthesizes nothing"
    );
    assert!(
        !output.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic.code(),
            DiagnosticCode::SuspiciousPolicyKey
                | DiagnosticCode::IneffectivePolicy
                | DiagnosticCode::InvalidPolicyValue
        )),
        "no policy diagnostic may fire on a policy-free catalog: {:#?}",
        output.diagnostics
    );
}

#[test]
fn sf_experimental_declares_its_result_policy() {
    let sources = lingrep_core::testing::catalogs::tracked_catalog_sources();
    let (_, text) = sources
        .iter()
        .find(|(path, _)| path == "patterns/discourse/sentence-final-experimental.lx")
        .expect("sf-experimental.lx is tracked");

    let output = compile_catalog(
        PatternSource::named("patterns/discourse/sentence-final-experimental.lx", text),
        CompileLimits::default(),
    )
    .expect("sf-experimental.lx compiles");

    let policy = output.matcher.catalog_policy();
    let count = |predicate: fn(&lingrep_core::fsm::PatternPolicy) -> bool| {
        policy.entries().values().filter(|e| predicate(e)).count()
    };
    assert_eq!(
        count(|entry| entry.output_name.is_some()),
        10,
        "declared renames: {policy:#?}"
    );
    assert_eq!(
        count(|entry| entry.groups.iter().any(|group| group == "trailing_copula")),
        10,
        "subjects declared in `%trailing_copula`: {policy:#?}"
    );

    for (group, expected) in [
        ("upper_layer", 79),
        ("s0_conditional", 3),
        ("aspect", 2),
        ("trailing_copula", 10),
    ] {
        assert_eq!(
            policy.group_index().members_of(group).map(<[_]>::len),
            Some(expected),
            "`%{group}` membership: {policy:#?}"
        );
    }
    for gone in ["S0", "S1", "S2", "S3"] {
        assert_eq!(
            policy.group_index().members_of(gone),
            None,
            "`%{gone}` is not declared: {policy:#?}"
        );
    }

    let ops = &policy.program().ops;
    let detaches = ops
        .iter()
        .filter(|op| {
            matches!(
                op,
                lingrep_core::fsm::policy_program::BoundOp::Associate {
                    effect: lingrep_core::fsm::policy_program::Effect::Detach,
                    subject: lingrep_core::fsm::policy_program::BoundSubject::Group(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(detaches, 1, "one `detach` over the group: {policy:#?}");

    let admits = ops
        .iter()
        .filter(|op| matches!(op, lingrep_core::fsm::policy_program::BoundOp::Admit { .. }))
        .count();
    assert_eq!(
        admits, 2,
        "the distance rule and the という rule: {policy:#?}"
    );

    assert_eq!(
        policy
            .hidden()
            .iter()
            .map(|(hidden, fragment)| (hidden.as_str(), fragment.as_str()))
            .collect::<Vec<_>>(),
        [("__policy__DA", "DA"), ("__policy__NEG", "NEG")]
    );
    assert!(
        output
            .matcher
            .patterns()
            .keys()
            .all(|name| !name.starts_with("__policy__")),
        "the synthesized emitter must stay out of the public catalog"
    );

    let authored: Vec<&str> = policy
        .program()
        .labels()
        .iter()
        .map(lingrep_core::fsm::policy_program::StatementLabel::text)
        .collect();
    assert_eq!(
        authored,
        vec![
            "exclude @ている with: @NEG, relation: after, evidence: raw.",
            "exclude @される with: %aspect, relation: after, evidence: current.",
            "detach %trailing_copula with: @DA, relation: at_end, evidence: raw.",
            "admit all terminal: {within: 5, anchor: propositional_end}.",
            "admit @という terminal: {exact: true, anchor: propositional_end}.",
            "require %s0_conditional with: %upper_layer, relation: in_sentence, evidence: current.",
        ],
        "{policy:#?}"
    );
}

fn sf_experimental_policy() -> lingrep_core::fsm::CatalogPolicy {
    let sources = lingrep_core::testing::catalogs::tracked_catalog_sources();
    let (_, text) = sources
        .iter()
        .find(|(path, _)| path == "patterns/discourse/sentence-final-experimental.lx")
        .expect("sf-experimental.lx is tracked");
    compile_catalog(
        PatternSource::named("patterns/discourse/sentence-final-experimental.lx", text),
        CompileLimits::default(),
    )
    .expect("sf-experimental.lx compiles")
    .matcher
    .catalog_policy()
    .clone()
}

#[test]
fn both_admits_measure_against_the_same_declared_anchor() {
    let policy = sf_experimental_policy();

    let admits: Vec<(Terminal, &str)> = policy
        .program()
        .ops
        .iter()
        .filter_map(|op| match op {
            lingrep_core::fsm::policy_program::BoundOp::Admit {
                terminal, anchor, ..
            } => Some((*terminal, anchor.as_str())),
            _ => None,
        })
        .collect();

    assert_eq!(
        admits,
        vec![
            (Terminal::Within(5), "propositional_end"),
            (Terminal::Exact, "propositional_end"),
        ],
        "the distance rule and the exact rule share one anchor: {policy:#?}"
    );
}

#[test]
fn a_definition_may_belong_to_several_groups() {
    let policy = catalog_policy_for(
        "groups: [\"a\", \"b\"]\np := [upos=NOUN].\n\
         groups: [\"b\"]\nq := [upos=VERB].\n",
    );
    let index = policy.group_index();
    assert_eq!(index.members_of("a").map(<[_]>::len), Some(1));
    assert_eq!(index.members_of("b").map(<[_]>::len), Some(2));
}

#[test]
fn group_membership_alone_adjudicates_nothing() {
    let matcher = matcher_for(
        "groups: [\"g\"]\np := [upos=NOUN] [upos=VERB].\n\
         groups: [\"g\"]\nq := [upos=VERB].\n",
    );
    let tokens = tokens_with_pos(&["NOUN", "VERB"]);
    let matches = matcher.find_matches(&tokens);
    let mut stats = lingrep_core::fsm::PolicyStats::default();
    let mut program =
        lingrep_core::fsm::ProgramStats::for_program(matcher.catalog_policy().program());
    let records = lingrep_core::fsm::apply_policy_records(
        matcher.catalog_policy(),
        &matches,
        &tokens,
        &matcher.anchor_positions(&tokens),
        &mut stats,
        &mut program,
        None,
    )
    .expect("no anchor is declared");
    assert_eq!(records.len(), 2, "overlapping group members both publish");
}

#[test]
fn an_empty_groups_list_is_rejected() {
    let diagnostics = compile_errors("groups: []\np := [upos=NOUN].\n");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code() == DiagnosticCode::InvalidPolicyValue
                && d.message.contains("at least one group name")),
        "{diagnostics:?}"
    );
}

#[test]
fn a_groups_list_of_non_strings_is_rejected() {
    let diagnostics = compile_errors("groups: [1]\np := [upos=NOUN].\n");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code() == DiagnosticCode::InvalidPolicyValue
                && d.message.contains("a list of strings")),
        "{diagnostics:?}"
    );
}

#[test]
fn a_group_name_that_cannot_be_written_as_a_reference_is_rejected() {
    for name in [
        "",
        " ",
        "has space",
        "1leading",
        "has-dash",
        "%sigil",
        "a.b",
    ] {
        let source = format!("groups: [{name:?}]\np := [upos=NOUN].\n");
        let diagnostics = compile_errors(&source);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code() == DiagnosticCode::InvalidPolicyValue
                    && d.message.contains("`%name`")),
            "{name:?}: {diagnostics:?}"
        );
    }
}

#[test]
fn a_group_name_the_grammar_accepts_is_admitted() {
    for name in ["g", "g1", "_g", "aB_9", "ようだ"] {
        let source = format!("groups: [{name:?}]\np := [upos=NOUN].\n");
        let policy = catalog_policy_for(&source);
        assert!(
            policy.group_index().members_of(name).is_some(),
            "{name:?} should be a declarable group"
        );
    }
}

#[test]
fn a_repeated_group_name_is_rejected() {
    let diagnostics = compile_errors("groups: [\"g\", \"g\"]\np := [upos=NOUN].\n");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code() == DiagnosticCode::InvalidPolicyValue && d.message.contains("twice")),
        "{diagnostics:?}"
    );
}

fn error_message(text: &str, why: &str) -> String {
    let error = compile_err(text, why);
    match error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.severity() == DiagnosticSeverity::Error)
    {
        Some(diagnostic) => diagnostic.message.clone(),
        None => panic!("expected a fatal diagnostic: {why}"),
    }
}

fn declaring(line: &str) -> String {
    format!("{line}\np := [text=a].\n")
}

#[test]
fn an_unknown_transform_operation_lists_valid_operations() {
    let message = error_message(
        &declaring("transform: [{op: \"reticulate\"}]"),
        "an invented operation is fatal",
    );
    assert!(message.contains("reticulate"), "{message}");
    assert!(message.contains("`drop_edge`"), "{message}");
    assert!(message.contains("`join`"), "{message}");
}

#[test]
fn a_substitute_with_no_later_join_is_rejected_as_inert() {
    let message = error_message(
        &declaring("transform: [{op: \"substitute\", component: \"last\", attr: \"lemma\"}]"),
        "a substitution nothing renders is fatal",
    );
    assert!(message.contains("join"), "{message}");
}

#[test]
fn a_join_before_a_substitute_does_not_satisfy_the_check() {
    let message = error_message(
        &declaring(
            "transform: [{op: \"join\"}, {op: \"substitute\", component: \"last\", attr: \"lemma\"}]",
        ),
        "a join preceding the substitution renders the unsubstituted unit",
    );
    assert!(message.contains("join"), "{message}");
}

#[test]
fn a_drop_edge_without_an_edge_is_rejected_without_default() {
    let message = error_message(
        &declaring(r#"transform: [{op: "drop_edge", drop: "[upos=AUX]"}, {op: "join"}]"#),
        "which edge is removed has no default",
    );
    assert!(message.contains("leading"), "{message}");
    assert!(message.contains("trailing"), "{message}");
}

#[test]
fn a_guard_referencing_a_definition_suggests_detach() {
    let message = error_message(
        &declaring(
            r#"transform: [{op: "drop_edge", edge: "trailing", drop: "@DA"}, {op: "join"}]"#,
        ),
        "a reference is not a guard",
    );
    assert!(message.contains("detach"), "{message}");
}

#[test]
fn a_multi_token_guard_is_rejected() {
    let message = error_message(
        &declaring(
            r#"transform: [{op: "drop_edge", edge: "trailing", drop: "[upos=AUX] [upos=ADP]"}, {op: "join"}]"#,
        ),
        "no operation can evaluate a guard wider than one token",
    );
    assert!(message.contains("single token predicate"), "{message}");
}

#[test]
fn a_substitute_targeting_more_than_one_token_lists_supported_components() {
    let message = error_message(
        &declaring(
            "transform: [{op: \"substitute\", component: \"span\", attr: \"lemma\"}, {op: \"join\"}]",
        ),
        "writing several tokens from one attribute has no defined meaning",
    );
    assert!(message.contains("first"), "{message}");
    assert!(message.contains("last"), "{message}");
}

#[test]
fn a_tag_map_mixing_sigilled_and_plain_keys_is_rejected() {
    let message = error_message(
        &declaring("tags: {voice: {$head: \"lemma\", plain: \"active\"}}"),
        "the `$` sigil distinguishes a projection from a presence mapping",
    );
    assert!(message.contains("$capture"), "{message}");
}

#[test]
fn a_tag_projecting_off_two_captures_is_rejected() {
    let message = error_message(
        &declaring("tags: {voice: {$head: \"lemma\", $tail: \"lemma\"}}"),
        "one tag carries one value",
    );
    assert!(message.contains("exactly one"), "{message}");
}

#[test]
fn every_render_is_rejected_while_the_registry_is_empty() {
    let error = compile_err(
        &declaring("render: \"verb_unit\""),
        "an unregistered renderer is fatal",
    );
    assert!(
        error
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code() == DiagnosticCode::UnknownRenderer),
        "{:#?}",
        error.diagnostics
    );
}

#[test]
fn a_misspelled_transform_key_is_reported_as_a_near_miss() {
    let output =
        compile(&declaring("transforms: [{op: \"join\"}]")).expect("a warning still compiles");
    assert!(
        output.diagnostics.iter().any(|diagnostic| {
            diagnostic.code() == DiagnosticCode::SuspiciousPolicyKey
                && diagnostic.message.contains("transform")
        }),
        "{:#?}",
        output.diagnostics
    );
}

#[test]
fn an_admit_mapping_carries_an_anchor_reference() {
    let policy = catalog_policy_for(&punct_anchor_with_terminal(
        "{within: 5, anchor: propositional_end}",
    ));
    let (terminal, anchor) = sole_admit(&policy);
    assert_eq!(terminal, Terminal::Within(5));
    assert_eq!(anchor, "propositional_end");
}

#[test]
fn an_admit_mapping_accepts_exact() {
    let policy = catalog_policy_for(PUNCT_ANCHOR);
    assert_eq!(sole_admit(&policy).0, Terminal::Exact);
}

fn sole_admit(policy: &lingrep_core::fsm::CatalogPolicy) -> (Terminal, String) {
    let mut found = policy.program().ops.iter().filter_map(|op| match op {
        lingrep_core::fsm::policy_program::BoundOp::Admit {
            terminal, anchor, ..
        } => Some((*terminal, anchor.to_string())),
        _ => None,
    });
    let admit = found.next().expect("the fixture declares one `admit`");
    assert!(found.next().is_none(), "the fixture declares only one");
    admit
}

#[test]
fn an_admit_mapping_is_closed_and_rejects_extra_fields() {
    let source =
        punct_anchor_with_terminal("{exact: true, anchor: propositional_end, edge: start}");
    let errors = compile_errors(&source);
    assert!(
        errors.iter().any(|d| d.message.contains("edge")),
        "an unknown `terminal:` field must be rejected; got {errors:?}"
    );
}

#[test]
fn an_admit_mapping_requires_exactly_one_distance() {
    for (value, expected) in [
        ("{anchor: propositional_end}", "declares a distance"),
        (
            "{exact: true, within: 5, anchor: propositional_end}",
            "not both",
        ),
        (
            "{exact: false, anchor: propositional_end}",
            "delete the whole `admit` statement",
        ),
    ] {
        let source = punct_anchor_with_terminal(value);
        let errors = compile_errors(&source);
        assert!(
            errors.iter().any(|d| d.message.contains(expected)),
            "`terminal: {value}` must be rejected for its distance; got {errors:?}"
        );
    }
}

#[test]
fn an_admit_rejects_a_quoted_anchor() {
    for value in [
        r#"{within: 5, anchor: "propositional_end"}"#,
        "{within: 5, anchor: 7}",
    ] {
        let source = punct_anchor_with_terminal(value);
        let errors = compile_errors(&source);
        assert!(
            errors
                .iter()
                .any(|d| d.message.contains("without quoting it")),
            "`terminal: {value}` must be rejected for its anchor; got {errors:?}"
        );
    }
}

#[test]
fn an_implausibly_large_admit_window_warns() {
    let over = punct_anchor_with_distance(Terminal::Within(65));
    let warnings = compile_warnings(&over);
    assert!(
        warnings
            .iter()
            .any(|d| d.code() == DiagnosticCode::ImplausiblePolicyValue
                && d.message.contains("65")),
        "a window over 64 tokens must emit ImplausiblePolicyValue; got {warnings:?}"
    );

    let at = punct_anchor_with_distance(Terminal::Within(64));
    assert!(
        !compile_warnings(&at)
            .iter()
            .any(|d| d.code() == DiagnosticCode::ImplausiblePolicyValue),
        "64 is the boundary and must not warn"
    );
}

#[test]
fn an_anchor_declaration_records_its_exclude_fragment() {
    let policy = catalog_policy_for(PUNCT_ANCHOR);
    assert_eq!(
        policy
            .anchors()
            .get("propositional_end")
            .map(CompactString::as_str),
        Some("TRAILING_APPARATUS")
    );
}

#[test]
fn an_anchor_list_declares_several() {
    let catalog = r#"
anchor: [{name: "a", exclude: "F"}, {name: "b", exclude: "G"}]
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment F := [upos=PUNCT]+.

max_nesting: {depth: 0, witness: ["これは重要である。|"], divergence: ["これは重要である|（田中）。"]}
fragment G := [upos=PUNCT]+ [upos=PUNCT].

pattern one := [text=x].

pattern two := [text=y].

policy
  admit @one terminal: {exact: true, anchor: a}.
  admit @two terminal: {exact: true, anchor: b}.
end
"#;
    let policy = catalog_policy_for(catalog);
    let anchors = policy.anchors();
    assert_eq!(anchors.len(), 2, "{anchors:?}");
    assert_eq!(anchors.get("a").map(CompactString::as_str), Some("F"));
    assert_eq!(anchors.get("b").map(CompactString::as_str), Some("G"));
}

#[test]
fn anchor_diagnostics_reject_each_malformed_shape() {
    let cases: &[(&str, DiagnosticCode, &str)] = &[
        (
            r#"
anchor: {name: "a", exclude: "F"}
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment F(x) := [text=${x}].
p := @F(=犬).
"#,
            DiagnosticCode::InvalidAnchorDeclaration,
            "literal argument",
        ),
        (
            "anchor: {name: \"a\", exclude: \"P\"}\npattern P := [text=x].\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "fragment",
        ),
        (
            "anchor: {name: \"a\", exclude: \"F\"}\nfragment F := [text=x]?.\n",
            DiagnosticCode::NullablePattern,
            "",
        ),
        (
            "anchor: {name: \"a\", exclude: \"MISSING\"}\nfragment F := [text=x].\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "MISSING",
        ),
        (
            "anchor: [{name: \"a\", exclude: \"F\"}, {name: \"a\", exclude: \"F\"}]\nfragment F := [text=x].\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "declared twice",
        ),
        (
            "anchor: {name: \"a\", exclude: \"F\", edge: \"end\"}\nfragment F := [text=x].\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "edge",
        ),
        (
            "anchor: {name: \"a\"}\nfragment F := [text=x].\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "exclude",
        ),
        (
            "anchor: {name: \"a\", exclude: \"F\"}\nfragment F := (?<x> [text=y]).\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "capture",
        ),
        (
            "anchor: {name: \"a\", exclude: \"F\"}\nfragment F := (?<x> [text=y]) same_as($x).\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "same_as",
        ),
        (
            "anchor: \"propositional_end\"\nfragment F := [text=x].\n",
            DiagnosticCode::InvalidAnchorDeclaration,
            "mapping",
        ),
    ];
    for (source, code, fragment) in cases {
        let errors = compile_errors(source);
        assert!(
            errors
                .iter()
                .any(|d| d.code() == *code && d.message.contains(fragment)),
            "expected {code:?} mentioning `{fragment}` for:\n{source}\ngot {errors:?}"
        );
    }
}

#[test]
fn two_declarations_of_one_anchor_name_must_match() {
    let conflicting = "anchor: {name: \"a\", exclude: \"F\"}\nfragment F := [text=x].\n\nanchor: {name: \"a\", exclude: \"G\"}\nfragment G := [text=y].\n";
    assert!(
        compile_errors(conflicting).iter().any(|d| {
            d.code() == DiagnosticCode::InvalidAnchorDeclaration
                && d.message.contains("declared twice")
        }),
        "an anchor excluding two different fragments must fail validation"
    );
    let replicated = r#"
anchor: {name: "a", exclude: "F"}
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment F := [upos=PUNCT]+.
anchor: {name: "a", exclude: "F"}
fragment G := [upos=SYM]+.

pattern p := [text=x] @G.

policy
  admit @p terminal: {exact: true, anchor: a}.
end
"#;
    assert_eq!(catalog_policy_for(replicated).anchors().len(), 1);
}

#[test]
fn a_conflict_inside_one_anchor_list_is_reported_as_a_conflict() {
    let source = "anchor: [{name: \"a\", exclude: \"F\"}, {name: \"a\", exclude: \"G\"}]\nfragment F := [text=x].\nanchor: [{name: \"a\", exclude: \"F\"}, {name: \"a\", exclude: \"G\"}]\nfragment G := [text=y].\n";
    let errors = compile_errors(source);
    assert!(
        errors.iter().any(|d| {
            d.code() == DiagnosticCode::InvalidAnchorDeclaration
                && d.message.contains("`F`")
                && d.message.contains("`G`")
        }),
        "conflicting excludes must report both fragments; got {errors:?}"
    );
    let repeat = "anchor: [{name: \"a\", exclude: \"F\"}, {name: \"a\", exclude: \"F\"}]\nfragment F := [text=x].\n";
    assert!(
        compile_errors(repeat).iter().any(|d| {
            d.code() == DiagnosticCode::InvalidAnchorDeclaration
                && d.message.contains("duplicates the first; delete it")
        }),
        "an identical repeat must report that the duplicate entry is redundant"
    );
}

#[test]
fn a_malformed_anchor_on_a_multi_definition_block_is_reported_once() {
    let source = "anchor: {name: \"a\", exclude: \"MISSING\"}\nfragment F := [text=x].\nanchor: {name: \"a\", exclude: \"MISSING\"}\nfragment G := [text=y].\n";
    let reports = compile_errors(source)
        .into_iter()
        .filter(|d| d.code() == DiagnosticCode::InvalidAnchorDeclaration)
        .count();
    assert_eq!(reports, 1, "one mistake, one report");
}

#[test]
fn an_exclude_fragment_may_use_lookaround() {
    let catalog = PUNCT_ANCHOR.replace(
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+.",
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+ not_preceded_by([text=な]).",
    );
    assert!(
        catalog.contains("not_preceded_by"),
        "the lookaround edit must have applied"
    );
    assert_eq!(
        catalog_policy_for(&catalog)
            .anchors()
            .get("propositional_end")
            .map(CompactString::as_str),
        Some("TRAILING_APPARATUS")
    );
}

#[test]
fn an_exclude_holding_a_specialized_lookaround_is_walked_as_an_assertion_body() {
    let catalog = PUNCT_ANCHOR.replace(
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+.",
        "fragment TRAILING_APPARATUS := preceded_by([lemma=な]) [upos=PUNCT]+.",
    );
    assert!(
        catalog.contains("preceded_by([lemma=な])"),
        "the lookaround edit must have applied"
    );
    let matcher = matcher_for(&catalog);
    assert!(
        matcher
            .required_attributes()
            .contains(&TokenAttributeIndex::Lemma.into()),
        "an attribute read only inside a lookaround inside an exclude must reach \
         the projection; got {:?}",
        matcher.required_attributes()
    );
}

#[test]
fn an_admit_referencing_an_undeclared_anchor_is_rejected() {
    let catalog = "pattern p := [text=x].\n\
                   policy\n  admit @p terminal: {exact: true, anchor: nowhere}.\nend\n";
    assert!(
        compile_errors(catalog).iter().any(|d| {
            d.code() == DiagnosticCode::InvalidPolicyValue && d.message.contains("nowhere")
        }),
        "an `admit` referencing an undeclared anchor must be rejected"
    );
}

#[test]
fn an_anchor_measured_against_only_by_an_admit_is_referenced() {
    let warnings = compile_warnings(PUNCT_ANCHOR);
    assert!(
        !warnings
            .iter()
            .any(|d| d.code() == DiagnosticCode::UnreferencedAnchor),
        "the `admit` measures against it; got {warnings:?}"
    );
}

#[test]
fn an_unresolvable_anchor_does_not_queue_behind_a_body_error() {
    let source = "pattern p := [text=x].\n\npattern always_empty := [text=y]*.\n\
                  policy\n  admit @p terminal: {exact: true, anchor: nowhere}.\nend\n";
    let errors = compile_errors(source);
    assert!(
        errors.iter().any(|d| {
            d.code() == DiagnosticCode::InvalidPolicyValue && d.message.contains("nowhere")
        }),
        "the unresolvable anchor must be reported even though the catalog also \
         has a body error; got {errors:?}"
    );
}

#[test]
fn an_unreferenced_anchor_points_at_its_own_declaration() {
    let catalog = r#"
anchor: {name: "measured", exclude: "TRAILING_APPARATUS"}
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment TRAILING_APPARATUS := [upos=PUNCT]+.

anchor: {name: "unmeasured", exclude: "TRAILING_APPARATUS"}
fragment ALSO_HERE := [upos=SYM]+.

pattern p := [text=x] @ALSO_HERE.

policy
  admit @p terminal: {exact: true, anchor: measured}.
end
"#;
    let warnings = compile_warnings(catalog);
    let unreferenced: Vec<_> = warnings
        .iter()
        .filter(|d| d.code() == DiagnosticCode::UnreferencedAnchor)
        .collect();
    assert_eq!(unreferenced.len(), 1, "{warnings:?}");
    let range = unreferenced[0].location().byte_range();
    assert_eq!(
        &catalog[range.clone()],
        "anchor",
        "the warning span covers the key declaring the unreferenced anchor"
    );
    assert_eq!(
        range.start,
        catalog
            .rfind("anchor: {name: \"unmeasured\"")
            .expect("the unmeasured declaration is present"),
        "the `unmeasured` declaration is reported, not the `measured` one above it \
         and not the exclude fragment they share"
    );
}

#[test]
fn an_unreferenced_anchor_warns() {
    let catalog = PUNCT_ANCHOR.replace(
        "anchor: {name: \"propositional_end\", exclude: \"TRAILING_APPARATUS\"}",
        "anchor: [{name: \"propositional_end\", exclude: \"TRAILING_APPARATUS\"}, \
         {name: \"unmeasured_end\", exclude: \"TRAILING_APPARATUS\"}]",
    );
    let warnings = compile_warnings(&catalog);
    assert!(
        warnings.iter().any(|d| {
            d.code() == DiagnosticCode::UnreferencedAnchor && d.message.contains("unmeasured_end")
        }),
        "got {warnings:?}"
    );
    assert!(
        !warnings
            .iter()
            .any(|d| d.code() == DiagnosticCode::UnreferencedAnchor
                && d.message.contains("`propositional_end`")),
        "the referenced anchor must not warn; got {warnings:?}"
    );
}

#[test]
fn an_exclude_fragment_is_not_reported_unused() {
    let warnings = compile_warnings(PUNCT_ANCHOR);
    assert!(
        !warnings
            .iter()
            .any(|d| d.code() == DiagnosticCode::UnusedFragment),
        "an anchor's exclude fragment is referenced by the declaration; got {warnings:?}"
    );
}

#[test]
fn structurally_identical_catalogs_share_a_digest() {
    assert_eq!(
        catalog_policy_for(PUNCT_ANCHOR).anchor_digest(),
        catalog_policy_for(PUNCT_ANCHOR).anchor_digest()
    );
}

#[test]
fn a_different_exclude_predicate_changes_the_digest() {
    assert_ne!(
        punct_anchor_matcher().catalog_policy().anchor_digest(),
        sym_anchor_matcher().catalog_policy().anchor_digest()
    );
}

#[test]
fn a_changed_transitive_helper_changes_the_digest() {
    let base = r#"
fragment INNER := [upos=PUNCT].
anchor: {name: "a", exclude: "OUTER"}
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment OUTER := @INNER+.

pattern p := [text=x].

policy
  admit @p terminal: {exact: true, anchor: a}.
end
"#;
    let changed = base.replace(
        "fragment INNER := [upos=PUNCT].",
        "fragment INNER := [unidic.pos2=句点].",
    );
    assert_ne!(
        catalog_policy_for(base).anchor_digest(),
        catalog_policy_for(&changed).anchor_digest()
    );
}

#[test]
fn a_changed_nested_lookaround_body_changes_the_digest() {
    let base = PUNCT_ANCHOR.replace(
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+.",
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+ not_preceded_by([text=な]).",
    );
    let changed = base.replace("[text=な]", "[text=に]");
    assert_ne!(
        catalog_policy_for(&base).anchor_digest(),
        catalog_policy_for(&changed).anchor_digest()
    );
}

#[test]
fn a_changed_lookaround_polarity_changes_the_digest() {
    let base = PUNCT_ANCHOR.replace(
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+.",
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+ not_preceded_by([text=な]).",
    );
    let changed = base.replace("not_preceded_by", "preceded_by");
    assert_ne!(
        catalog_policy_for(&base).anchor_digest(),
        catalog_policy_for(&changed).anchor_digest()
    );
}

#[test]
fn a_changed_repetition_bound_changes_the_digest() {
    let base = PUNCT_ANCHOR.replace("[upos=PUNCT]+", "[upos=PUNCT]{1,3}");
    let changed = PUNCT_ANCHOR.replace("[upos=PUNCT]+", "[upos=PUNCT]{1,4}");
    assert_ne!(
        catalog_policy_for(&base).anchor_digest(),
        catalog_policy_for(&changed).anchor_digest()
    );
}

#[test]
fn a_catalog_with_no_anchors_has_the_empty_digest() {
    assert_eq!(
        catalog_policy_for("pattern p := [text=x].\n").anchor_digest(),
        &AnchorSetDigest::default()
    );
    assert_ne!(
        matcher_for(PUNCT_ANCHOR).catalog_policy().anchor_digest(),
        &AnchorSetDigest::default(),
        "a catalog that declares an anchor must not carry the empty digest"
    );
}

#[test]
fn an_attribute_used_only_in_an_anchor_exclude_is_projected() {
    let matcher = punct_anchor_matcher();
    assert!(
        matcher
            .required_attributes()
            .contains(&TokenAttributeIndex::Pos.into()),
        "an anchor exclude's attributes must reach the projection; got {:?}",
        matcher.required_attributes()
    );
}

#[test]
fn a_nesting_claim_reaches_the_compiled_matcher() {
    let matcher = punct_anchor_matcher();
    let claims = matcher.nesting_claims();
    assert_eq!(claims.len(), 1, "{claims:?}");
    let claim = claims
        .get("propositional_end")
        .expect("keyed by anchor name, not by the exclude fragment");
    assert_eq!(claim.depth, 0);
    assert_eq!(claim.witness.len(), 1);
    assert_eq!(claim.divergence.len(), 1);
    assert_eq!(claim.witness[0].sentence(), "これは重要である。");
    assert_eq!(claim.witness[0].sentinel(), 8);
    assert_eq!(claim.witness[0].to_string(), "これは重要である|。");
}

#[test]
fn an_exclude_fragment_without_a_nesting_claim_is_rejected() {
    let source = PUNCT_ANCHOR
        .lines()
        .filter(|line| !line.trim_start().starts_with("max_nesting:"))
        .collect::<Vec<_>>()
        .join("\n");
    let errors = compile_errors(&source);
    assert!(
        errors.iter().any(|d| {
            d.code() == DiagnosticCode::InvalidNestingClaim && d.message.contains("max_nesting")
        }),
        "got {errors:?}"
    );
}

#[test]
fn a_malformed_nesting_claim_reports_without_a_dictionary() {
    for value in [
        "{depth: 0}",
        r#"{depth: 0, witness: [], divergence: ["a|b"]}"#,
        r#"{depth: 0, witness: ["これは重要である|。"], divergence: []}"#,
        r#"{depth: 0, witness: ["no sentinel"], divergence: ["a|b"]}"#,
        r#"{depth: 0, witness: ["two|sentinels|here"], divergence: ["a|b"]}"#,
        r#"{depth: -1, witness: ["a|b"], divergence: ["c|d"]}"#,
        r#"{depth: 0, witness: ["a|b"], divergence: ["c|d"], upstream: "x"}"#,
        "2",
    ] {
        let source = PUNCT_ANCHOR.replace(
            r#"{depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}"#,
            value,
        );
        let errors = compile_errors(&source);
        assert!(
            errors
                .iter()
                .any(|d| d.code() == DiagnosticCode::InvalidNestingClaim),
            "{value}: got {errors:?}"
        );
    }
}

#[test]
fn a_nesting_claim_on_a_fragment_that_is_no_anchor_exclude_is_rejected() {
    let source = PUNCT_ANCHOR.to_owned()
        + "\nmax_nesting: {depth: 0, witness: [\"a|b\"], divergence: [\"c|d\"]}\nfragment UNCLAIMED := [upos=SYM]+.\n";
    let errors = compile_errors(&source);
    assert!(
        errors
            .iter()
            .any(|d| d.code() == DiagnosticCode::InvalidNestingClaim
                && d.message.contains("UNCLAIMED")),
        "got {errors:?}"
    );
}

#[test]
fn a_nesting_claim_replicated_across_a_block_is_read_once() {
    let source = PUNCT_ANCHOR.replace(
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+.",
        "fragment TRAILING_APPARATUS := [upos=PUNCT]+ @TAIL.\nfragment TAIL := [upos=PUNCT].",
    );
    assert_eq!(catalog_policy_for(&source).nesting_claims().len(), 1);
}

#[test]
fn a_nesting_claim_on_a_nullable_fragment_reports_nullable_pattern() {
    let source = PUNCT_ANCHOR.replace("[upos=PUNCT]+.", "[upos=PUNCT]?.");
    let errors = compile_errors(&source);
    assert!(
        errors
            .iter()
            .any(|d| d.code() == DiagnosticCode::NullablePattern),
        "got {errors:?}"
    );
}

#[test]
fn a_misspelled_max_nesting_is_suggested() {
    let warnings = compile_warnings(
        &PUNCT_ANCHOR.replace("pattern toiu :=", "max_nestng: 2\npattern toiu :="),
    );
    assert!(
        warnings.iter().any(|d| {
            d.code() == DiagnosticCode::SuspiciousPolicyKey && d.message.contains("max_nesting")
        }),
        "got {warnings:?}"
    );
}

#[test]
fn an_identical_claim_in_a_separate_block_is_still_unreferenced() {
    let source = PUNCT_ANCHOR.to_owned()
        + "\nmax_nesting: {depth: 0, witness: [\"これは重要である|。\"], divergence: [\"これは重要である|（田中）。\"]}\nfragment UNCLAIMED := [upos=SYM]+.\n";
    let errors = compile_errors(&source);
    assert!(
        errors
            .iter()
            .any(|d| d.code() == DiagnosticCode::InvalidNestingClaim
                && d.message.contains("UNCLAIMED")),
        "got {errors:?}"
    );
}

#[test]
fn a_nullable_exclude_without_a_claim_reports_nullable_pattern() {
    let source = PUNCT_ANCHOR
        .replace("[upos=PUNCT]+.", "[upos=PUNCT]?.")
        .lines()
        .filter(|line| !line.trim_start().starts_with("max_nesting:"))
        .collect::<Vec<_>>()
        .join("\n");
    let errors = compile_errors(&source);
    assert!(
        errors
            .iter()
            .any(|d| d.code() == DiagnosticCode::NullablePattern),
        "the nullability diagnostic must be reported; got {errors:?}"
    );
    assert!(
        !errors
            .iter()
            .any(|d| d.code() == DiagnosticCode::InvalidNestingClaim),
        "the missing claim must not displace it; got {errors:?}"
    );
}

#[test]
fn a_statement_label_is_its_source_text_and_line() {
    let matcher = matcher_for(
        "pattern a := [upos=NOUN].\n\
         pattern b := [upos=VERB].\n\
         policy\n  \
         resolve all rank: [longest, start, end, pattern].\n\
         end\n",
    );
    let labels = matcher.catalog_policy().program().labels();
    assert_eq!(labels.len(), 1, "one statement");
    assert_eq!(
        labels[0].text(),
        "resolve all rank: [longest, start, end, pattern]."
    );
    assert_eq!(labels[0].line(), 4, "1-based, counting the policy header");
}

#[test]
fn a_multi_line_statement_collapses_to_one_label_line() {
    let matcher = matcher_for(
        "fragment DA := [lemma=だ].\n\
         pattern a := [upos=NOUN].\n\
         policy\n  \
         detach @a\n    \
         with: @DA,\n    \
         relation: at_end,\n    \
         evidence: raw.\n\
         end\n",
    );
    let labels = matcher.catalog_policy().program().labels();
    assert_eq!(
        labels[0].text(),
        "detach @a with: @DA, relation: at_end, evidence: raw."
    );
    assert_eq!(labels[0].line(), 4);
}

#[test]
fn labels_and_operations_stay_index_aligned() {
    let matcher = matcher_for(
        "fragment DA := [lemma=だ].\n\
         pattern a := [upos=NOUN].\n\
         policy\n  \
         resolve all rank: [longest, start, end, pattern].\n  \
         detach @a with: @DA, relation: at_end, evidence: raw.\n  \
         admit @a terminal: {exact: true, anchor: sentence_end}.\n\
         end\n",
    );
    let program = matcher.catalog_policy().program();
    assert_eq!(program.ops.len(), 3);
    assert_eq!(program.labels().len(), program.ops.len());
    assert!(program.labels()[2].text().starts_with("admit @a"));
}

#[test]
fn a_published_attribute_joins_the_projection_without_constraining_anything() {
    let plain = matcher_for("pattern p := [upos=VERB].\n");
    let declared = matcher_for("publish: [\"conllu.misc\"]\npattern p := [upos=VERB].\n");

    let names = |matcher: &lingrep_core::fsm::CompiledCatalog| {
        matcher
            .execution_attributes()
            .iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>()
    };
    assert!(!names(&plain).contains(&"conllu.misc".to_owned()));
    assert!(names(&declared).contains(&"conllu.misc".to_owned()));

    let tokens = tokens_with_pos(&["VERB", "NOUN"]);
    assert_eq!(plain.find_matches(&tokens), declared.find_matches(&tokens));
}

#[test]
fn a_published_attribute_binds_against_either_value_kind() {
    use lingrep_core::token_match::{AttributeKind, SchemaAttribute, TokenSchema};

    let matcher = matcher_for("publish: [\"conllu.misc\"]\npattern p := [upos=VERB].\n");
    for kind in [AttributeKind::Scalar, AttributeKind::StringSet] {
        let schema = TokenSchema::new([
            SchemaAttribute::new("upos", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("conllu.misc", kind).unwrap(),
        ])
        .unwrap();
        let bound = matcher
            .bind_with_projection(
                &schema,
                lingrep_core::execution::cached_run_attributes(&matcher),
            )
            .unwrap_or_else(|error| panic!("{kind:?} must bind: {error}"));
        assert!(
            bound
                .projection()
                .keys()
                .iter()
                .any(|key| key.as_str() == "conllu.misc"),
            "{kind:?}"
        );
    }
}

#[test]
fn an_unusable_publish_list_is_rejected() {
    for (line, expected) in [
        ("publish: []", "a non-empty list"),
        ("publish: \"conllu.misc\"", "a non-empty list"),
        ("publish: [1]", "a list of strings"),
        ("publish: [\"Not An Attribute\"]", "not a token attribute"),
        ("publish: [\"conllu.misc\", \"conllu.misc\"]", "named twice"),
    ] {
        let message = error_message(&declaring(line), line);
        assert!(message.contains(expected), "{line}: {message}");
    }
}

#[test]
fn publish_on_a_fragment_is_ineffective_policy() {
    let warnings =
        compile_warnings("publish: [\"norm\"]\nfragment f := [upos=VERB].\npattern p := @f.\n");
    assert!(
        warnings
            .iter()
            .any(|warning| warning.code() == DiagnosticCode::IneffectivePolicy),
        "{warnings:?}"
    );
}

#[test]
fn published_entries_keep_the_first_representative_in_the_callers_order() {
    let matcher = matcher_for(
        r#"
output_name: "shared"
first := [text=a].
output_name: "shared"
second := [text=b].
other := [text=c].
"#,
    );
    let policy = matcher.catalog_policy();
    let entries = [("second", 20), ("other", 30), ("first", 10), ("second", 40)];
    assert_eq!(
        policy.published_entries(entries).collect::<Vec<_>>(),
        [("shared", 20), ("other", 30)]
    );
    assert_eq!(
        policy.published_names(entries.iter().map(|(name, _)| *name)),
        ["shared", "other"]
    );
}

#[test]
fn compiler_rejects_scoped_lookarounds_in_anchor_exclusions() {
    for body in [
        "[upos=PUNCT]+ followed_by([text=a], within=document)",
        "[upos=PUNCT]+ preceded_by([text=a], within=paragraph)",
        "@helper",
    ] {
        let source = PUNCT_ANCHOR.replace(
            "fragment TRAILING_APPARATUS := [upos=PUNCT]+.",
            &format!("fragment TRAILING_APPARATUS := {body}.\nfragment helper := [upos=PUNCT]+ followed_by([text=a], within=document)."),
        );
        let errors = compile_errors(&source);
        assert!(
            errors
                .iter()
                .any(|error| error.code() == DiagnosticCode::ScopedLookaroundUnsupported)
        );
    }
}
