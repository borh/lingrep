#![allow(clippy::panic)]
//! The Boolean algebra of token tests.

use crate::support::{rejects_with, token_with};
use lingrep_core::fsm::{
    CompileError, CompileLimits, CompiledCatalog, DiagnosticCode, Match, PatternSource,
    compile_catalog,
};
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

use crate::policy_helpers::compile_warnings;

fn token_without_pos1() -> TokenInfo {
    TokenInfo::default()
}

fn matches_token(matcher: &CompiledCatalog, token: &TokenInfo) -> bool {
    !matcher.find_matches(std::slice::from_ref(token)).is_empty()
}

fn token_with_pos1(pos1: &str) -> TokenInfo {
    let mut token = TokenInfo::default();
    token.set(TokenAttributeIndex::Pos1, pos1.into());
    token
}

#[test]
fn a_complemented_atom_holds_for_a_token_missing_the_attribute() {
    let complemented = compile_single("atom := [!(unidic.pos1=動詞)].");
    let plain_negation = compile_single("atom := [unidic.pos1 not in {動詞}].");

    let token = token_without_pos1();

    assert!(
        matches_token(&complemented, &token),
        "!(unidic.pos1=動詞) must hold for a token with no pos1"
    );
    assert!(
        !matches_token(&plain_negation, &token),
        "pos1 not in {{動詞}} must not hold for a token with no pos1"
    );
}

#[test]
fn a_complemented_atom_behaves_as_ordinary_negation_once_the_attribute_is_present() {
    let complemented = compile_single("atom := [!(unidic.pos1=動詞)].");

    let matching = token_with_pos1("動詞");
    let non_matching = token_with_pos1("名詞");

    assert!(
        !matches_token(&complemented, &matching),
        "!(unidic.pos1=動詞) must not hold for a token whose pos1 is 動詞"
    );
    assert!(
        matches_token(&complemented, &non_matching),
        "!(unidic.pos1=動詞) must hold for a token whose pos1 is 名詞"
    );
}

fn corpus() -> Vec<TokenInfo> {
    use TokenAttributeIndex::{Orth, Pos1, Pos3};
    vec![
        TokenInfo::default(),
        token_with(&[(Orth, "a")]),
        token_with(&[(Orth, "b")]),
        token_with(&[(Orth, "q")]),
        token_with(&[(Pos1, "x")]),
        token_with(&[(Orth, "a"), (Pos1, "x")]),
        token_with(&[(Orth, "b"), (Pos1, "x")]),
        token_with(&[(Orth, "a"), (Pos1, "y")]),
        token_with(&[(Orth, "犬"), (Pos1, "名詞")]),
        token_with(&[(Orth, "猫"), (Pos1, "名詞")]),
        token_with(&[(Orth, "犬"), (Pos1, "動詞")]),
        token_with(&[(Orth, "走る"), (Pos1, "動詞")]),
        token_with(&[(Orth, "静か"), (Pos1, "形状詞")]),
        token_with(&[(Orth, "元気"), (Pos1, "名詞"), (Pos3, "形状詞可能")]),
        token_with(&[(Orth, "両方"), (Pos1, "形状詞"), (Pos3, "形状詞可能")]),
    ]
}

fn compile_single(source: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("token-test.lx", source),
        CompileLimits::default(),
    )
    .unwrap_or_else(|error| panic!("must compile: {source}\n{error}"))
    .matcher
}

fn compile_single_err(source: &str) -> CompileError {
    match compile_catalog(
        PatternSource::named("token-test.lx", source),
        CompileLimits::default(),
    ) {
        Ok(_) => panic!("expected a compile error, but this compiled: {source}"),
        Err(error) => error,
    }
}

fn matches_of(matcher: &CompiledCatalog, tokens: &[TokenInfo]) -> Vec<Match> {
    matcher.find_matches(tokens)
}

#[test]
fn conjunction_binds_tighter_than_disjunction() {
    let corpus = corpus();
    let tight = compile_single("t := [unidic.pos1=名詞 & text=犬 | unidic.pos1=動詞].");
    let explicit = compile_single("t := [(unidic.pos1=名詞 & text=犬) | unidic.pos1=動詞].");
    let wrong = compile_single("t := [unidic.pos1=名詞 & (text=犬 | unidic.pos1=動詞)].");

    assert_eq!(matches_of(&tight, &corpus), matches_of(&explicit, &corpus));
    assert_ne!(
        matches_of(&tight, &corpus),
        matches_of(&wrong, &corpus),
        "the other grouping accepts a different language, so the assertion \
         above is not vacuous"
    );
}

#[test]
fn a_named_test_complemented_differs_from_the_negated_operator() {
    let complement = compile_single(
        "test verbal := unidic.pos1=動詞.\n\
         t := [!@verbal].",
    );
    let operator = compile_single("t := [unidic.pos1!=動詞].");
    let tokens = corpus();

    assert_ne!(
        matches_of(&complement, &tokens),
        matches_of(&operator, &tokens),
        "the true complement must admit the token with no pos1, and `!=` must not"
    );
    let complement_starts = matches_of(&complement, &tokens)
        .iter()
        .map(|found| found.start)
        .collect::<Vec<_>>();
    let operator_starts = matches_of(&operator, &tokens)
        .iter()
        .map(|found| found.start)
        .collect::<Vec<_>>();
    assert!(
        complement_starts.contains(&0) && !operator_starts.contains(&0),
        "the divergence is exactly the attribute-less token: {complement_starts:?} \
         versus {operator_starts:?}"
    );
}

#[test]
fn a_token_disjunction_equals_the_hand_written_alternation() {
    let corpus = corpus();
    let sugar = compile_single("t := [unidic.pos1=形状詞 | unidic.pos3=形状詞可能].");
    let manual = compile_single("t := [unidic.pos1=形状詞] | [unidic.pos3=形状詞可能].");
    assert_eq!(matches_of(&sugar, &corpus), matches_of(&manual, &corpus));
    assert!(
        !matches_of(&sugar, &corpus).is_empty(),
        "the corpus must exercise both branches"
    );
}

#[test]
fn the_algebra_holds() {
    let corpus = corpus();
    for (left, right) in [
        ("t := [text=a | text=a].", "t := [text=a]."),
        ("t := [text=a | text=b].", "t := [text=b | text=a]."),
        ("t := [text=a & text=a].", "t := [text=a]."),
        (
            "t := [(text=a | text=b) & unidic.pos1=x].",
            "t := [unidic.pos1=x & (text=b | text=a)].",
        ),
        (
            "t := [!(text=a & unidic.pos1=x)].",
            "t := [!(text=a) | !(unidic.pos1=x)].",
        ),
        (
            "t := [!(text=a | unidic.pos1=x)].",
            "t := [!(text=a) & !(unidic.pos1=x)].",
        ),
        ("t := [!(!(text=a))].", "t := [text=a]."),
    ] {
        assert_eq!(
            matches_of(&compile_single(left), &corpus),
            matches_of(&compile_single(right), &corpus),
            "{left} and {right} must accept the same language"
        );
    }
}

#[test]
fn a_test_reference_is_substitution() {
    let corpus = corpus();
    let named = compile_single(
        "test nominal := unidic.pos1=名詞 | unidic.pos3=形状詞可能.\n\
         t := [@nominal & text=元気].",
    );
    let inline = compile_single("t := [(unidic.pos1=名詞 | unidic.pos3=形状詞可能) & text=元気].");
    assert_eq!(matches_of(&named, &corpus), matches_of(&inline, &corpus));
}

#[test]
fn a_test_may_not_share_a_name_with_a_set_or_a_definition() {
    for source in [
        "set X := {a}.\ntest X := text=a.\nt := [@X].",
        "fragment X := [text=a].\ntest X := text=a.\nt := [text=b] @X.",
        "test X := text=a.\ntest X := text=b.\nt := [@X].",
    ] {
        let error = compile_single_err(source);
        assert!(
            rejects_with(&error, DiagnosticCode::DuplicateDefinition),
            "{source} must be rejected as a duplicate name, got {error}"
        );
    }
}

#[test]
fn a_test_reference_cycle_is_rejected() {
    for source in [
        "test a := @b.\ntest b := @a.\nt := [@a].",
        "test a := @a.\nt := [@a].",
        "test a := text=x & @b.\ntest b := text=y | @c.\ntest c := !(@a).\nt := [@a].",
    ] {
        let error = compile_single_err(source);
        assert!(
            rejects_with(&error, DiagnosticCode::ReferenceCycle),
            "{source} must be rejected as a cycle, got {error}"
        );
    }
}

#[test]
fn a_reference_of_the_wrong_kind_inside_brackets_reports_the_kind_found() {
    for (source, expected) in [
        ("fragment F := [text=a].\nt := [@F].", "is a fragment"),
        ("set S := {a}.\nt := [@S].", "is a set"),
        ("t := [@nope].", "undefined test @nope"),
    ] {
        let error = compile_single_err(source);
        assert!(
            rejects_with(&error, DiagnosticCode::UndefinedReference),
            "{source} must be rejected as an undefined reference, got {error}"
        );
        assert!(
            error.to_string().contains(expected),
            "{source} must include `{expected}`, got {error}"
        );
    }
}

#[test]
fn an_unspaced_pipe_is_rejected() {
    let error = compile_single_err("t := [text=a|text=b].");
    assert!(
        rejects_with(&error, DiagnosticCode::PipeInBareValue),
        "the unspaced spelling must be rejected, got {error}"
    );
    let message = error.to_string();
    assert!(
        message.contains("a|text=b"),
        "the error must show the value that would have been built, got {message}"
    );
    assert!(
        message.contains("\\u007C"),
        "the error must include the escape recovery, got {message}"
    );
    assert!(
        message.contains("space the operands"),
        "the error must include the spacing recovery, got {message}"
    );
}

#[test]
fn the_spaced_disjunction_is_the_one_the_author_meant() {
    let corpus = corpus();
    let spaced = matches_of(&compile_single("t := [text=a | text=b]."), &corpus);
    assert_eq!(
        spaced,
        matches_of(&compile_single("t := ([text=a] | [text=b])."), &corpus),
        "the spaced spelling is the disjunction the author meant"
    );
    assert!(!spaced.is_empty(), "the fixture must discriminate the two");
}

#[test]
fn a_spaced_disjunction_and_a_regex_alternation_still_compile() {
    for source in [
        "t := [text=a | text=b].",
        "t := [text~/a|b/].",
        "t := [text!~/a|b/].",
        "t := [text=a & unidic.pos1=名詞].",
    ] {
        let warnings = compile_warnings(source);
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.code() == DiagnosticCode::PipeInBareValue),
            "{source} must not warn, got {warnings:?}"
        );
    }
}

#[test]
fn every_unquoted_literal_position_is_covered() {
    for source in [
        "t := [text=a|b].",
        "t := [text!=a|b].",
        "t := [text~a|b].",
        "t := [text in {a|b, c}].",
        "t := [text not in {a|b, c}].",
        "set S := {a|b}.\nt := [text in @S].",
    ] {
        let error = compile_single_err(source);
        assert!(
            rejects_with(&error, DiagnosticCode::PipeInBareValue),
            "{source} must be rejected, got {error}"
        );
    }
}

#[test]
fn no_tracked_catalog_contains_a_bare_value_with_a_pipe() {
    for (name, text) in lingrep_core::testing::catalogs::tracked_catalog_sources() {
        compile_catalog(PatternSource::named(&name, &text), CompileLimits::default())
            .unwrap_or_else(|error| panic!("{name} must compile: {error}"));
    }
}

#[test]
fn the_escaped_pipe_recovery_compiles_and_decodes() {
    let corpus = [token_with(&[(TokenAttributeIndex::Orth, "a|b")])];
    let matches = matches_of(&compile_single("t := [text=a\\u007Cb]."), &corpus);
    assert_eq!(
        matches.len(),
        1,
        "the escaped pipe must decode to the literal `a|b`, got {matches:?}"
    );
}

#[test]
fn a_quoted_token_test_value_is_rejected() {
    let error = compile_single_err("t := [text=\"の\"].");
    assert!(
        rejects_with(&error, DiagnosticCode::QuotedAttributeValue),
        "a quoted token-test value must be rejected, got {error}"
    );
    let message = error.to_string();
    assert!(
        message.contains("\"の\""),
        "the error must show the literal that would have been built, got {message}"
    );
    assert!(
        message.contains("Write `の`"),
        "the error must include the unquoted spelling, got {message}"
    );
    assert!(
        message.contains("\\u0022"),
        "the error must include the escape for a literal quote, got {message}"
    );
}

#[test]
fn every_unquoted_literal_position_rejects_a_quoted_value() {
    for source in [
        "t := [text=\"a\"].",
        "t := [text!=\"a\"].",
        "t := [text~\"a\"].",
        "t := [text in {\"a\", b}].",
        "t := [text not in {\"a\", b}].",
        "set S := {\"a\"}.\nt := [text in @S].",
        "t := [conllu.misc has \"a=b\"].",
        "t := [conllu.misc has any {\"a=b\"}].",
    ] {
        let error = compile_single_err(source);
        assert!(
            rejects_with(&error, DiagnosticCode::QuotedAttributeValue),
            "{source} must be rejected, got {error}"
        );
    }
}

#[test]
fn the_quote_escape_recovery_and_an_interior_quote_still_compile() {
    let corpus = [token_with(&[(TokenAttributeIndex::Orth, "\"x\"")])];
    let matches = matches_of(&compile_single("t := [text=\\u0022x\\u0022]."), &corpus);
    assert_eq!(
        matches.len(),
        1,
        "the escaped quotes must decode to the literal `\"x\"`, got {matches:?}"
    );

    for source in ["t := [text=a\"b].", "t := [text~/\"a\"/]."] {
        compile_catalog(
            PatternSource::named("quote.lx", source),
            CompileLimits::default(),
        )
        .unwrap_or_else(|error| panic!("{source} must compile: {error}"));
    }
}

#[test]
fn a_test_referenced_in_expression_position_reports_the_kind_found() {
    let error = compile_single_err("test t := text=a.\npattern p := @t.");
    assert!(
        rejects_with(&error, DiagnosticCode::UndefinedReference),
        "a test in expression position is an undefined reference, got {error}"
    );
    assert!(
        error.to_string().contains("is a test"),
        "the message must report the kind found, got {error}"
    );
    assert!(
        !error.to_string().contains("undefined reference @t"),
        "the kind-blind wording must not appear, got {error}"
    );
}

#[test]
fn the_any_token_predicate_and_a_redundant_group_are_unchanged() {
    let corpus = corpus();
    let any = compile_single("t := [].");
    assert_eq!(
        matches_of(&any, &corpus).len(),
        corpus.len(),
        "`[]` constrains nothing, so it matches every token including the \
         attribute-less one"
    );
    assert_eq!(
        matches_of(&compile_single("t := [(text=a)]."), &corpus),
        matches_of(&compile_single("t := [text=a]."), &corpus),
    );
}

#[test]
fn an_over_wide_token_test_is_rejected_with_its_branch_count() {
    let body = (0..7)
        .map(|i| format!("(text=a{i} | text=b{i})"))
        .collect::<Vec<_>>()
        .join(" & ");
    let error = compile_single_err(&format!("t := [{body}]."));
    assert!(rejects_with(&error, DiagnosticCode::TokenTestTooComplex));
}

fn doubling_chain_with(levels: usize, references: usize) -> String {
    let mut source = String::from("test t0 := text=a.\n");
    for level in 1..levels {
        source.push_str(&format!(
            "test t{level} := @t{prev} & @t{prev}.\n",
            prev = level - 1
        ));
    }
    let token = format!("[@t{}]", levels - 1);
    source.push_str("t := ");
    source.push_str(&vec![token; references].join(" "));
    source.push_str(".\n");
    source
}

fn doubling_chain(levels: usize) -> String {
    doubling_chain_with(levels, 1)
}

#[test]
fn a_test_reference_chain_that_doubles_at_each_level_is_rejected() {
    let error = compile_single_err(&doubling_chain(12));
    assert!(
        rejects_with(&error, DiagnosticCode::TokenTestExpansionTooLarge),
        "a twelve-level doubling chain must be rejected, got {error}"
    );

    let shallow = compile_single(&doubling_chain(8));
    let corpus = corpus();
    assert_eq!(
        matches_of(&shallow, &corpus),
        matches_of(&compile_single("t := [text=a]."), &corpus),
        "a chain within budget compiles, and `a & a & … & a` is `a`"
    );
}

#[test]
fn a_catalog_amplifying_a_deep_chain_across_many_tokens_is_rejected_promptly() {
    let source = doubling_chain_with(10, 30_000);
    let started = std::time::Instant::now();
    let error = compile_single_err(&source);
    let elapsed = started.elapsed();

    assert!(
        rejects_with(&error, DiagnosticCode::TokenTestExpansionTooLarge),
        "an amplified chain must be rejected, got {error}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(15),
        "rejection must not wait for the full expansion; took {elapsed:?}"
    );
    assert_eq!(
        error
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code() == DiagnosticCode::TokenTestExpansionTooLarge)
            .count(),
        1,
        "an exhausted catalog budget is reported once"
    );
}

#[test]
fn a_disjunctive_token_composes_with_a_quantifier() {
    let corpus = corpus();
    assert_eq!(
        matches_of(&compile_single("t := [text=a | text=b]{2}."), &corpus),
        matches_of(&compile_single("t := ([text=a] | [text=b]){2}."), &corpus),
    );
    assert_eq!(
        matches_of(&compile_single("t := [text=a | text=b]+."), &corpus),
        matches_of(&compile_single("t := ([text=a] | [text=b])+."), &corpus),
    );
}

#[test]
fn a_disjunctive_token_composes_with_a_lookaround() {
    let corpus = corpus();
    assert_eq!(
        matches_of(
            &compile_single("t := [text=b] followed_by([text=q | unidic.pos1=x])."),
            &corpus,
        ),
        matches_of(
            &compile_single("t := [text=b] followed_by([text=q] | [unidic.pos1=x])."),
            &corpus,
        ),
    );
    assert_eq!(
        matches_of(
            &compile_single(
                "test absent_pos1 := !(unidic.pos1=x).\nt := [text=a] not_preceded_by([@absent_pos1]).",
            ),
            &corpus,
        ),
        matches_of(
            &compile_single("t := [text=a] not_preceded_by([!(unidic.pos1=x)])."),
            &corpus,
        ),
    );
}

#[test]
fn an_unreferenced_test_is_reported_transitively() {
    let warnings = compile_warnings(
        "test lonely := text=a.\n\
         fragment orphan := [@lonely].\n\
         pattern live := [text=b].",
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.code() == DiagnosticCode::UnusedTest)
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.code() == DiagnosticCode::UnusedFragment)
    );
}

#[test]
fn a_test_referenced_by_an_always_reachable_pattern_is_not_reported_unused() {
    let warnings = compile_warnings("test used := text=a.\npattern live := [@used].");
    assert!(
        !warnings
            .iter()
            .any(|w| w.code() == DiagnosticCode::UnusedTest),
        "a test reachable from an always-reachable pattern must not be unused: {warnings:?}"
    );
}
