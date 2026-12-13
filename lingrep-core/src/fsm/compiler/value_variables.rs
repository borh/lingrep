use compact_str::CompactString;

use super::diagnostic::{CompileError, DiagnosticCode, DiagnosticSeverity};
use super::model::{
    ExprTree, ParsedAttr, ParsedAttrValue, ParsedDefinition, ParsedDefinitionBody, ParsedExpr,
    ParsedTest, SourceRegistry, SourceSpan,
};
use crate::token_match::AttributeKey;

pub(super) fn validate(
    definition: &ParsedDefinition,
    sources: &SourceRegistry,
    allowed_in_definition: bool,
) -> Result<bool, CompileError> {
    let ParsedDefinitionBody::Pattern { expr, .. } = &definition.body else {
        return Ok(false);
    };
    let mut declared = false;
    for (expr, allowed) in expr.descendants_with(allowed_in_definition, |parent, allowed| {
        *allowed
            && !matches!(
                parent,
                ParsedExpr::Lookaround(_)
                    | ParsedExpr::AnyOrder { .. }
                    | ParsedExpr::Intersection { .. }
                    | ParsedExpr::Repeat { max: None, .. }
            )
    }) {
        if let ParsedExpr::Token(test, _) = expr {
            let mut bound_here = None;
            check_test(test, allowed, sources, &mut declared, &mut bound_here)?;
            if let Some(span) = bound_here
                && disjunctive(test)
            {
                return Err(CompileError::from_diagnostics(vec![sources.diagnostic(
                    span,
                    DiagnosticCode::Syntax,
                    "a token test with a value variable must be conjunctive",
                    DiagnosticSeverity::Error,
                )]));
            }
        }
    }
    Ok(declared)
}

pub(super) fn reject_in_named_test(
    test: &ParsedTest,
    sources: &SourceRegistry,
) -> Result<(), CompileError> {
    check_test(test, false, sources, &mut false, &mut None)
}

fn check_test(
    test: &ParsedTest,
    allowed: bool,
    sources: &SourceRegistry,
    declared: &mut bool,
    bound_here: &mut Option<SourceSpan>,
) -> Result<(), CompileError> {
    match test {
        ParsedTest::Attr(ParsedAttr {
            value: ParsedAttrValue::ValueVariable { span, .. },
            ..
        }) => {
            let error = |message| {
                CompileError::from_diagnostics(vec![sources.diagnostic(
                    *span,
                    DiagnosticCode::Syntax,
                    message,
                    DiagnosticSeverity::Error,
                )])
            };
            if !allowed {
                return Err(error(
                    "a value variable requires a positive conjunctive token test in an emitting definition and outside lookarounds, intersections, any_order and unbounded repetitions",
                ));
            }
            if bound_here.is_some() {
                return Err(error("a token test may use only one value-variable atom"));
            }
            *declared = true;
            *bound_here = Some(*span);
        }
        ParsedTest::And(parts) | ParsedTest::Or(parts) => {
            let allowed = allowed && matches!(test, ParsedTest::And(_));
            for part in parts {
                check_test(part, allowed, sources, declared, bound_here)?;
            }
        }
        ParsedTest::Not(inner) => check_test(inner, false, sources, declared, bound_here)?,
        _ => {}
    }
    Ok(())
}

fn disjunctive(test: &ParsedTest) -> bool {
    match test {
        ParsedTest::Or(_) => true,
        ParsedTest::And(parts) => parts.iter().any(disjunctive),
        _ => false,
    }
}

pub(super) fn take(test: &mut ParsedTest) -> Option<(AttributeKey, SourceSpan, CompactString)> {
    match test {
        ParsedTest::Attr(attribute) => {
            let ParsedAttrValue::ValueVariable { span, ref name } = attribute.value else {
                return None;
            };
            let result = (attribute.attr.clone(), span, name.clone());
            *test = ParsedTest::And(Vec::new());
            Some(result)
        }
        ParsedTest::And(parts) => parts.iter_mut().find_map(take),
        _ => None,
    }
}
