//! Compiles transform guards from metadata; only conjunctions of inline attribute tests are accepted.

use super::model::{ParsedAttr, ParsedAttrValue, ParsedExpr, ParsedTest};
use super::{CompileLimits, PatternSource, lower::lower_document};
use crate::fsm::AttrValue;
use crate::fsm::policy::CompiledGuard;

/// Synthetic definition name used when lowering a guard; appears in parser error messages and carries no `__policy__` prefix because guards are not synthesized emitters.
const GUARD_DEFINITION: &str = "guard";

pub(super) fn compile_guard(source: &str) -> Result<CompiledGuard, String> {
    let document = format!("{GUARD_DEFINITION} := {source}.");
    let program = lower_document(
        &PatternSource::named("<guard>", &document),
        &CompileLimits::default(),
    )
    .map_err(|error| format!("is not a valid lingrep patterns token predicate ({error})"))?;

    let [definition] = program.definitions.as_slice() else {
        return Err("must be a single token predicate, not several declarations".to_owned());
    };

    match unwrap_groups(
        definition
            .expr()
            .expect("guard source lowers to an ordinary pattern"),
    ) {
        ParsedExpr::Token(test, _) => Ok(CompiledGuard::new(
            flatten_guard_conjunction(test)?
                .into_iter()
                .map(resolve_guard_attr)
                .collect::<Result<Vec<_>, _>>()?,
            source.trim().to_owned(),
        )),
        ParsedExpr::Reference { name, .. } => Err(format!(
            "names `@{name}`, but a guard is a token predicate — removing an edge by naming a \
             definition is what a `policy` block's `detach … relation: at_end` does"
        )),
        ParsedExpr::NamedGroup { .. } | ParsedExpr::SameAs { .. } => Err(
            "may not capture: a guard is evaluated against one token, with no match in progress \
             to bind a name in"
                .to_owned(),
        ),
        ParsedExpr::Lookaround(_) | ParsedExpr::Assertion(_) => Err(
            "may not assert position: a guard is evaluated against one token, with no surrounding \
             context to consult"
                .to_owned(),
        ),
        ParsedExpr::Sequence(_)
        | ParsedExpr::Alternation(_)
        | ParsedExpr::AnyOrder { .. }
        | ParsedExpr::Intersection { .. }
        | ParsedExpr::Repeat { .. }
        | ParsedExpr::Group(_) => Err(
            "must be a single token predicate — every operation that reads a guard judges one \
             token at a time, so a wider expression has nothing to be evaluated against"
                .to_owned(),
        ),
    }
}

fn flatten_guard_conjunction(test: &ParsedTest) -> Result<Vec<&ParsedAttr>, String> {
    let mut attributes = Vec::new();
    collect_guard_attrs(test, &mut attributes)?;
    Ok(attributes)
}

fn collect_guard_attrs<'a>(
    test: &'a ParsedTest,
    out: &mut Vec<&'a ParsedAttr>,
) -> Result<(), String> {
    match test {
        ParsedTest::Attr(attribute) => {
            out.push(attribute);
            Ok(())
        }
        ParsedTest::And(operands) => {
            for operand in operands {
                collect_guard_attrs(operand, out)?;
            }
            Ok(())
        }
        ParsedTest::Or(_) | ParsedTest::Not(_) => Err(
            "must be a conjunction of attribute tests: every operation that reads a guard judges \
             one token against one predicate, so `|` and `!` have nothing to be evaluated as"
                .to_owned(),
        ),
        ParsedTest::Reference { name, .. } => Err(format!(
            "references the test `@{name}`, but a guard is compiled with the definition that \
             carries it, before the catalog's `test` declarations are accumulated — write the \
             attributes inline"
        )),
    }
}

fn unwrap_groups(expr: &ParsedExpr) -> &ParsedExpr {
    let mut current = expr;
    while let ParsedExpr::Group(inner) = current {
        current = inner;
    }
    current
}

fn resolve_guard_attr(parsed: &ParsedAttr) -> Result<crate::fsm::SymbolicAttrValue, String> {
    match &parsed.value {
        ParsedAttrValue::Resolved(value) => Ok(AttrValue {
            attr: parsed.attr.clone(),
            value: value.clone(),
            complement: false,
        }),
        ParsedAttrValue::Set { name, .. } | ParsedAttrValue::SetAny { name, .. } => Err(format!(
            "references the set `@{name}`, but a guard is compiled with the definition that \
             carries it, before the catalog's `set` declarations are accumulated — write the \
             members inline"
        )),
        ParsedAttrValue::ValueVariable { .. } | ParsedAttrValue::LiteralParameter { .. } => {
            Err("uses a scalar binding outside its declaring body".to_owned())
        }
        ParsedAttrValue::Near { .. } => Err(
            "uses `near`, but word vectors are unavailable while guards compile; write the values inline"
                .to_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token_match::{TokenAttributeIndex, TokenInfoTrait};
    use compact_str::CompactString;

    /// Test token storing only explicitly provided attributes so absent attributes can be tested.
    struct Token(Vec<(TokenAttributeIndex, CompactString)>);

    impl Token {
        fn new(attributes: &[(TokenAttributeIndex, &str)]) -> Self {
            Self(
                attributes
                    .iter()
                    .map(|(index, value)| (*index, CompactString::new(value)))
                    .collect(),
            )
        }
    }

    impl TokenInfoTrait for Token {
        fn get(&self, index: TokenAttributeIndex) -> Option<&CompactString> {
            self.0
                .iter()
                .find(|(candidate, _)| *candidate == index)
                .map(|(_, value)| value)
        }
    }

    #[test]
    fn a_token_predicate_matches_and_rejects_by_matcher_semantics() {
        let guard = compile_guard("[upos=AUX]").expect("a token predicate compiles");
        assert!(guard.matches(&Token::new(&[(TokenAttributeIndex::Pos, "AUX")])));
        assert!(!guard.matches(&Token::new(&[(TokenAttributeIndex::Pos, "VERB")])));
        assert!(!guard.matches(&Token::new(&[(TokenAttributeIndex::Lemma, "AUX")])));
    }

    #[test]
    fn set_membership_and_negation_compile_as_one_predicate() {
        let guard = compile_guard("[upos in {AUX, ADP} & lemma != れる]")
            .expect("a conjunction of attribute tests compiles");
        assert!(guard.matches(&Token::new(&[
            (TokenAttributeIndex::Pos, "ADP"),
            (TokenAttributeIndex::Lemma, "か"),
        ])));
        assert!(!guard.matches(&Token::new(&[
            (TokenAttributeIndex::Pos, "AUX"),
            (TokenAttributeIndex::Lemma, "れる"),
        ])));
        assert!(!guard.matches(&Token::new(&[
            (TokenAttributeIndex::Pos, "VERB"),
            (TokenAttributeIndex::Lemma, "か"),
        ])));
    }

    #[test]
    fn the_any_token_predicate_admits_a_token_with_no_attributes() {
        let guard = compile_guard("[]").expect("the any-token predicate compiles");
        assert!(guard.matches(&Token::new(&[])));
    }

    #[test]
    fn redundant_parentheses_are_not_a_wider_expression() {
        let guard = compile_guard("([upos=AUX])").expect("a parenthesized predicate compiles");
        assert!(guard.matches(&Token::new(&[(TokenAttributeIndex::Pos, "AUX")])));
    }

    #[test]
    fn a_reference_is_rejected_and_names_detach() {
        let error = compile_guard("@DA").expect_err("a reference is not a guard");
        assert!(error.contains("detach"), "{error}");
    }

    #[test]
    fn a_named_set_is_rejected_before_catalog_accumulation() {
        let error =
            compile_guard("[upos in @CONTENT]").expect_err("a set reference is not a guard");
        assert!(error.contains("CONTENT"), "names the set: {error}");
        assert!(
            error.contains("before the catalog's `set` declarations are accumulated"),
            "explains why the reference is invalid: {error}"
        );
    }

    #[test]
    fn a_named_test_is_rejected_before_catalog_accumulation() {
        let error = compile_guard("[@boundary]").expect_err("a test reference is not a guard");
        assert!(error.contains("boundary"), "names the test: {error}");
        assert!(
            error.contains("before the catalog's `test` declarations are accumulated"),
            "explains why the reference is invalid: {error}"
        );
    }

    #[test]
    fn a_disjunction_or_complement_is_rejected() {
        for source in [
            "[upos=AUX | upos=ADP]",
            "[!(upos=AUX)]",
            "[upos=AUX & !(lemma=だ)]",
        ] {
            let error = compile_guard(source).expect_err("a Boolean test is not a guard");
            assert!(
                error.contains("conjunction of attribute tests"),
                "{source} must be rejected as not a conjunction: {error}"
            );
            assert!(
                error.contains("`|` and `!`"),
                "{source} must name the rejected operators: {error}"
            );
        }
    }

    #[test]
    fn a_sequence_is_rejected() {
        let error = compile_guard("[upos=AUX] [upos=ADP]").expect_err("a sequence is not a guard");
        assert!(error.contains("single token predicate"), "{error}");
    }

    #[test]
    fn a_quantifier_is_rejected() {
        let error = compile_guard("[upos=AUX]+").expect_err("a quantified body is not a guard");
        assert!(error.contains("single token predicate"), "{error}");
    }

    #[test]
    fn a_capture_is_rejected() {
        let error = compile_guard("(?<x> [upos=AUX])").expect_err("a named group is not a guard");
        assert!(error.contains("may not capture"), "{error}");
    }

    #[test]
    fn lookaround_is_rejected() {
        let error =
            compile_guard("followed_by([upos=AUX])").expect_err("lookaround is not a guard");
        assert!(error.contains("may not assert position"), "{error}");
    }

    #[test]
    fn a_syntactically_broken_guard_reports_the_parse_failure() {
        let error = compile_guard("[upos=").expect_err("unbalanced brackets do not compile");
        assert!(
            error.contains("not a valid lingrep patterns token predicate"),
            "{error}"
        );
    }

    #[test]
    fn guards_are_equal_when_they_constrain_tokens_identically() {
        assert_eq!(
            compile_guard("[upos=AUX]").expect("compiles"),
            compile_guard("[ upos = AUX ]").expect("compiles"),
        );
        assert_ne!(
            compile_guard("[upos=AUX]").expect("compiles"),
            compile_guard("[upos=ADP]").expect("compiles"),
        );
    }
}
