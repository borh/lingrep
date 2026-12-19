#![allow(clippy::panic)]
//! Named value sets: `set NAME := {…}.` and `[attr in @NAME]`.

use lingrep_core::fsm::{
    CompileLimits, CompiledCatalog, DiagnosticCode, FsmBuilder, PatternSource, compile_catalog,
};
use lingrep_core::testing::tokenize_japanese;
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};

fn token(orth: &str, kana: &str) -> TokenInfo {
    let mut token = TokenInfo::default();
    token.set(TokenAttributeIndex::Orth, orth.into());
    token.set(TokenAttributeIndex::Kana, kana.into());
    token
}

fn compile(source: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("sets.lx", source),
        CompileLimits::default(),
    )
    .unwrap_or_else(|error| panic!("compile: {error}"))
    .matcher
}

#[test]
fn a_named_set_matches_exactly_where_its_inline_form_does() {
    let named =
        compile("set IU := {言う, いう}.\npattern p := [text=と] [unidic.orthbase in @IU].\n");
    let inline = compile("pattern p := [text=と] [unidic.orthbase in {言う, いう}].\n");

    let tokens = tokenize_japanese("それは事実だという");
    assert_eq!(
        named.find_matches(&tokens),
        inline.find_matches(&tokens),
        "a named set and its inline form are the same predicate"
    );
    assert!(
        !named.find_matches(&tokens).is_empty(),
        "the fixture must match so the comparison is non-empty"
    );
}

#[test]
fn one_set_serves_both_polarities() {
    let matcher = compile(
        "set CONTENT := {動詞, 助動詞}.\n\
         pattern verbal := [unidic.pos1 in @CONTENT].\n\
         pattern other := [unidic.pos1 not in @CONTENT].\n",
    );
    let tokens = tokenize_japanese("猫が走る");
    let matches = matcher.find_matches(&tokens);
    assert!(
        matches.iter().any(|m| m.pattern == "verbal"),
        "the positive polarity matches: {matches:?}"
    );
    assert!(
        matches.iter().any(|m| m.pattern == "other"),
        "the negative polarity matches: {matches:?}"
    );
}

#[test]
fn an_escape_decodes_inside_a_set_declaration() {
    let named = compile("set SPACE := {\\u3000, x}.\npattern p := [text in @SPACE].\n");
    let inline = compile("pattern p := [text in {\\u3000, x}].\n");
    let tokens = tokenize_japanese("猫\u{3000}犬");
    assert_eq!(named.find_matches(&tokens), inline.find_matches(&tokens));
}

#[test]
fn a_cross_document_set_diagnostic_names_the_right_document() {
    let mut builder = FsmBuilder::new();
    // Pad `first.lx` past the reference offset in `second.lx` so an unremapped
    // span resolves inside `first.lx` instead of panicking in `SourceRegistry`.
    builder
        .add_document(PatternSource::named(
            "first.lx",
            "pattern a := [text=あ].\npattern b := [text=い].\npattern c := [text=う].\n",
        ))
        .expect("first document");
    builder
        .add_document(PatternSource::named(
            "second.lx",
            "pattern d := [text in @NOWHERE].\n",
        ))
        .expect("second document");
    let Err(error) = builder.build() else {
        panic!("an undefined set is a compile error");
    };
    let sources: Vec<&str> = error
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.location().source_name())
        .collect();
    assert_eq!(
        sources,
        vec!["second.lx"],
        "diagnostic must identify the document containing the reference: {error}"
    );
}

#[test]
fn a_name_cannot_be_a_set_here_and_a_definition_there() {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named("lexicons.lx", "set X := {あ}.\n"))
        .expect("lexicon document");
    builder
        .add_document(PatternSource::named(
            "catalog.lx",
            "fragment X := [text=あ].\npattern p := @X.\n",
        ))
        .expect("catalog document");
    let Err(error) = builder.build() else {
        panic!("a name declared as both a set and a definition is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("duplicate definition") && rendered.contains('X'),
        "the rule is catalog-scoped, so it fires across documents: {rendered}"
    );
    let duplicate = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::DuplicateDefinition)
        .expect("the collision is reported");
    assert_eq!(
        duplicate.location().source_name(),
        "catalog.lx",
        "the later declaration must be the primary diagnostic location: {rendered}"
    );
    let [note] = duplicate.related_locations() else {
        panic!("the collision must report both declarations");
    };
    assert_eq!(
        note.location().source_name(),
        "lexicons.lx",
        "the earlier declaration must be the related location: {rendered}"
    );
}

#[test]
fn the_earlier_declaration_carries_the_note_whichever_kind_it_is() {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named(
            "catalog.lx",
            "fragment X := [text=あ].\npattern p := @X.\n",
        ))
        .expect("catalog document");
    builder
        .add_document(PatternSource::named("lexicons.lx", "set X := {あ}.\n"))
        .expect("lexicon document");
    let Err(error) = builder.build() else {
        panic!("a name declared as both a definition and a set is a compile error");
    };
    let duplicate = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::DuplicateDefinition)
        .expect("the collision is reported");
    assert_eq!(
        duplicate.location().source_name(),
        "lexicons.lx",
        "the later set declaration must be primary: {error}"
    );
    let [note] = duplicate.related_locations() else {
        panic!("the collision must report both declarations");
    };
    assert_eq!(
        note.location().source_name(),
        "catalog.lx",
        "the earlier definition must be the related location: {error}"
    );
}

#[test]
fn a_set_and_a_fragment_share_a_document_and_the_later_one_is_primary() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "set X := {あ}.\nfragment X := [text=あ].\npattern p := @X.\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a name declared as both a set and a definition is a compile error");
    };
    let duplicate = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::DuplicateDefinition)
        .expect("the collision is reported");
    assert_eq!(
        duplicate.location().line(),
        2,
        "the later fragment must be primary: {error}"
    );
    let [note] = duplicate.related_locations() else {
        panic!("the collision must report both declarations");
    };
    assert_eq!(
        note.location().line(),
        1,
        "the earlier set must be the related location: {error}"
    );
}

#[test]
fn the_same_pair_with_the_declarations_swapped_shares_a_document() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "fragment X := [text=あ].\npattern p := @X.\nset X := {あ}.\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a name declared as both a definition and a set is a compile error");
    };
    let duplicate = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::DuplicateDefinition)
        .expect("the collision is reported");
    assert_eq!(
        duplicate.location().line(),
        3,
        "the later set must be primary: {error}"
    );
    let [note] = duplicate.related_locations() else {
        panic!("the collision must report both declarations");
    };
    assert_eq!(
        note.location().line(),
        1,
        "the earlier fragment must be the related location: {error}"
    );
}

#[test]
fn a_set_declared_twice_is_rejected_and_reports_the_first() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "set X := {あ}.\nset X := {い}.\npattern p := [text in @X].\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a name declared twice as a set is a compile error");
    };
    let duplicate = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::DuplicateDefinition)
        .expect("the collision is reported");
    assert_eq!(
        duplicate.location().line(),
        2,
        "the second declaration must be primary: {error}"
    );
    let [note] = duplicate.related_locations() else {
        panic!("the collision must report both declarations");
    };
    assert_eq!(
        note.location().line(),
        1,
        "the first declaration must be the related location: {error}"
    );
}

#[test]
fn an_annotation_run_before_a_set_is_rejected_and_does_not_drift() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "layer: \"S1\"\nset S := {あ}.\npattern p := [text in @S].\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("an annotation run above a `set` is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("annotates no definition"),
        "expected dangling-run diagnostic: {rendered}"
    );
    assert_eq!(
        error.diagnostics[0].location().line(),
        1,
        "diagnostic must point at the annotation line: {rendered}"
    );

    let matcher = compile("set S := {あ}.\nlayer: \"S1\"\npattern p := [text in @S].\n");
    assert_eq!(
        matcher.patterns().len(),
        1,
        "an annotation run after the set must bind to the following definition"
    );
}

#[test]
fn a_duplicate_set_member_is_rejected() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "set S := {あ, あ}.\npattern p := [text in @S].\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a repeated member is a compile error");
    };
    assert!(
        error.to_string().contains("set members must be unique"),
        "expected duplicate-member diagnostic: {error}"
    );
}

#[test]
fn a_regex_set_member_is_rejected_without_naming_an_operator() {
    let Err(error) = compile_catalog(
        PatternSource::named("sets.lx", "set S := {/あ/}.\npattern p := [text in @S].\n"),
        CompileLimits::default(),
    ) else {
        panic!("a regex member is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("regex"),
        "expected regex diagnostic: {rendered}"
    );
    assert!(
        !rendered.contains("!~"),
        "diagnostic must not suggest `!~` for a set declaration: {rendered}"
    );
}

#[test]
fn an_undefined_set_reference_names_the_kind() {
    let Err(error) = compile_catalog(
        PatternSource::named("sets.lx", "pattern p := [text in @MISSING].\n"),
        CompileLimits::default(),
    ) else {
        panic!("an undefined set is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("undefined set") && rendered.contains("MISSING"),
        "expected undefined-set diagnostic naming MISSING: {rendered}"
    );
}

#[test]
fn a_fragment_after_in_is_told_apart_from_a_typo() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "fragment ARU := [text=ある].\npattern p := [text in @ARU].\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a fragment after `in` is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("is a fragment") && rendered.contains("only a set can follow"),
        "diagnostic must report the found fragment kind and expected set: {rendered}"
    );
}

#[test]
fn a_pattern_after_in_names_its_own_visibility() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "pattern ARU := [text=ある].\npattern p := [text in @ARU].\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a pattern after `in` is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("is a pattern") && rendered.contains("only a set can follow"),
        "diagnostic must report the found pattern visibility: {rendered}"
    );
}

#[test]
fn a_set_in_pattern_position_is_told_apart_from_a_typo() {
    let Err(error) = compile_catalog(
        PatternSource::named("sets.lx", "set S := {あ}.\npattern p := @S [text=x].\n"),
        CompileLimits::default(),
    ) else {
        panic!("a set in pattern position is a compile error");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("is a set") && rendered.contains("not an expression"),
        "diagnostic must report the found set kind and expected expression: {rendered}"
    );
}

#[test]
fn a_set_sigil_with_no_name_is_rejected_by_recovery() {
    for source in [
        "pattern p := [text in @].\n",
        "pattern p := [text in @ ].\n",
    ] {
        let Err(error) = compile_catalog(
            PatternSource::named("s.lx", source),
            CompileLimits::default(),
        ) else {
            panic!("`@` with no name is a syntax error: {source:?}");
        };
        assert_eq!(error.diagnostics[0].code(), DiagnosticCode::Syntax);
        assert!(
            error.to_string().contains("missing `identifier`"),
            "expected parser recovery diagnostic for missing identifier: {error}"
        );
    }
}

#[test]
fn an_unused_set_and_the_unused_fragment_holding_it_report_together() {
    let output = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "set S := {あ}.\nfragment orphan := [text in @S].\npattern p := [text=x].\n",
        ),
        CompileLimits::default(),
    )
    .expect("compiles");
    let codes: Vec<_> = output
        .diagnostics
        .iter()
        .map(lingrep_core::fsm::Diagnostic::code)
        .collect();
    assert!(
        codes.contains(&DiagnosticCode::UnusedFragment),
        "expected UnusedFragment diagnostic: {codes:?}"
    );
    assert!(
        codes.contains(&DiagnosticCode::UnusedSet),
        "expected UnusedSet diagnostic in the same pass: {codes:?}"
    );
}

#[test]
fn a_referenced_set_is_not_reported_unused() {
    let output = compile_catalog(
        PatternSource::named("sets.lx", "set S := {あ}.\npattern p := [text in @S].\n"),
        CompileLimits::default(),
    )
    .expect("compiles");
    assert!(
        !output
            .diagnostics
            .iter()
            .any(|d| d.code() == DiagnosticCode::UnusedSet),
        "a referenced set must not trigger UnusedSet: {:?}",
        output.diagnostics
    );
}

#[test]
fn a_set_declared_in_one_document_resolves_from_another() {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named(
            "lexicons.lx",
            "set VERBS := {走る, 鳴く}.\n",
        ))
        .expect("lexicon document");
    builder
        .add_document(PatternSource::named(
            "catalog.lx",
            "pattern verbal := [text in @VERBS].\n",
        ))
        .expect("catalog document");
    let output = builder.build().expect("binds across documents");

    let tokens = tokenize_japanese("猫が走る");
    assert!(
        !output.matcher.find_matches(&tokens).is_empty(),
        "the reference must resolve against the other document's set"
    );
}

#[test]
fn a_set_may_be_declared_after_the_document_referencing_it() {
    let mut builder = FsmBuilder::new();
    builder
        .add_document(PatternSource::named(
            "catalog.lx",
            "pattern verbal := [text in @VERBS].\n",
        ))
        .expect("catalog document");
    builder
        .add_document(PatternSource::named(
            "lexicons.lx",
            "set VERBS := {走る, 鳴く}.\n",
        ))
        .expect("lexicon document");
    let output = builder.build().expect("binds regardless of order");

    let tokens = tokenize_japanese("猫が走る");
    assert!(!output.matcher.find_matches(&tokens).is_empty());
}

#[test]
fn a_set_resolves_inside_lookaround() {
    let named = compile(
        "set IU := {言う, いう}.\npattern p := [text=と] followed_by([unidic.orthbase in @IU]).\n",
    );
    let inline =
        compile("pattern p := [text=と] followed_by([unidic.orthbase in {言う, いう}]).\n");

    let tokens = tokenize_japanese("それは事実だという");
    let matches = named.find_matches(&tokens);
    assert_eq!(
        matches,
        inline.find_matches(&tokens),
        "the guard's sub-expression must resolve the set identically to the inline form"
    );
    assert!(
        !matches.is_empty(),
        "the fixture must match so the comparison is non-empty"
    );
}

#[test]
fn a_set_resolves_under_a_quantifier() {
    let named =
        compile("set CONTENT := {動詞, 助動詞}.\npattern p := [unidic.pos1 in @CONTENT]{1,2}.\n");
    let inline = compile("pattern p := [unidic.pos1 in {動詞, 助動詞}]{1,2}.\n");

    let tokens = tokenize_japanese("それは事実だという");
    let matches = named.find_matches(&tokens);
    assert_eq!(
        matches,
        inline.find_matches(&tokens),
        "a repeated set-bearing predicate must match identically to its inline form"
    );
    assert!(
        !matches.is_empty(),
        "the fixture must match so the comparison is non-empty"
    );
}

#[test]
fn a_set_resolves_inside_a_capture_consumed_by_same_as() {
    let named = compile(
        "set X := {a, b}.\npattern p := (?<unit> [text in @X]) same_as($unit, by=unidic.kana).\n",
    );
    let inline =
        compile("pattern p := (?<unit> [text in {a, b}]) same_as($unit, by=unidic.kana).\n");

    let tokens = [token("a", "ア"), token("a", "ア"), token("c", "ウ")];
    let matches = named.find_matches(&tokens);
    assert_eq!(
        matches,
        inline.find_matches(&tokens),
        "the captured predicate must resolve the set identically to its inline form"
    );
    let [single] = matches.as_slice() else {
        panic!("expected one reduplication match, got: {matches:?}");
    };
    assert_eq!((single.start, single.end), (0, 2));
    assert_eq!(
        single.captures[0].name, "unit",
        "the capture name must be preserved"
    );
}

#[test]
fn a_policy_operand_naming_a_set_reports_set_kind_instead_of_undeclared() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "set S := {動詞}.\npattern p := [unidic.pos1 in @S].\npolicy\n  exclude @p with: @S, \
             relation: after, evidence: raw.\nend\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("a set is not a definition, so the operand does not resolve");
    };
    let rendered = error.to_string();
    assert!(
        !rendered.contains("does not declare"),
        "diagnostic must not report S as undeclared: {rendered}"
    );
    assert!(
        rendered.contains("declares as a `set`"),
        "diagnostic must report that S is declared as a set: {rendered}"
    );
    let diagnostic = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code() == DiagnosticCode::UndefinedReference)
        .expect("expected UndefinedReference diagnostic");
    let [note] = diagnostic.related_locations() else {
        panic!("diagnostic must link to the set declaration: {rendered}");
    };
    assert_eq!(
        note.location().line(),
        1,
        "related location must point to line 1: {rendered}"
    );
}

#[test]
fn an_operand_naming_nothing_at_all_keeps_the_undeclared_message() {
    let Err(error) = compile_catalog(
        PatternSource::named(
            "sets.lx",
            "set S := {動詞}.\npattern p := [unidic.pos1 in @S].\npolicy\n  exclude @p with: @NOPE, \
             relation: after, evidence: raw.\nend\n",
        ),
        CompileLimits::default(),
    ) else {
        panic!("`@NOPE` is undeclared");
    };
    let rendered = error.to_string();
    assert!(
        rendered.contains("does not declare") && rendered.contains("NOPE"),
        "expected undeclared diagnostic for NOPE: {rendered}"
    );
}
