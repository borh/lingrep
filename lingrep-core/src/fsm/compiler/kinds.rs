use std::collections::{BTreeMap, BTreeSet};

use crate::token_match::{AttributeKey, AttributeKind};

use super::diagnostic::{
    CompileError, DiagnosticCode, DiagnosticLocation, DiagnosticSeverity, RelatedDiagnosticLocation,
};
use super::model::{
    BoundDefinitionBody, BoundExpr, BoundProgram, DefinitionId, ExprTree as _, NodeComparison,
};

pub(crate) type KindSites = BTreeMap<(AttributeKey, AttributeKind), DiagnosticLocation>;

pub(super) fn attribute_kind_sites(
    program: &BoundProgram,
    evaluated: &BTreeSet<DefinitionId>,
) -> Result<KindSites, CompileError> {
    let mut spans = BTreeMap::new();
    for definition in &program.definitions {
        let mut record = |key: &AttributeKey, kind, span| {
            spans.entry((key.clone(), kind)).or_insert(span);
        };
        if let BoundDefinitionBody::Lexicon { by, .. } = &definition.body {
            for key in by {
                record(key, AttributeKind::Scalar, definition.span);
            }
        }
        if !evaluated.contains(&definition.id) {
            continue;
        }
        if let Some(expr) = definition.expr() {
            let mut token_spans = program
                .token_spans
                .get(&definition.id)
                .into_iter()
                .flatten();
            for node in expr.descendants() {
                if let BoundExpr::ValueTest {
                    attribute, span, ..
                } = node
                {
                    record(attribute, AttributeKind::Scalar, *span);
                }
                if let BoundExpr::Token(test)
                | BoundExpr::ValueTest {
                    predicate: test, ..
                } = node
                {
                    let span = token_spans.next().copied().unwrap_or(definition.span);
                    for atom in test {
                        if let Some(kind) = atom.value.required_kind() {
                            record(&atom.attr, kind, span);
                        }
                    }
                }
            }
        }
        for comparison in definition.node_constraints() {
            if let NodeComparison::Attributes { keys, .. } = &comparison.comparison {
                for (key, (_, span)) in keys.iter().zip(&comparison.operands) {
                    record(key, AttributeKind::Scalar, *span);
                }
            }
        }
    }

    let mut diagnostics = Vec::new();
    for ((key, kind), span) in &spans {
        if *kind == AttributeKind::StringSet
            && let Some(scalar) = spans.get(&(key.clone(), AttributeKind::Scalar))
        {
            let (first, second) = if scalar.source() < span.source()
                || (scalar.source() == span.source()
                    && scalar.byte_range().start <= span.byte_range().start)
            {
                (scalar, span)
            } else {
                (span, scalar)
            };
            diagnostics.push(
                program
                    .sources
                    .diagnostic(
                        *second,
                        DiagnosticCode::AttributeKindConflict,
                        format!("attribute `{key}` is used as both a scalar and a string-set"),
                        DiagnosticSeverity::Error,
                    )
                    .with_related_location(RelatedDiagnosticLocation::new(
                        program.sources.location(*first),
                        "the other value kind is required here",
                    )),
            );
        }
    }
    if diagnostics.is_empty() {
        Ok(spans
            .into_iter()
            .map(|(key, span)| (key, program.sources.location(span)))
            .collect())
    } else {
        Err(CompileError::from_diagnostics(diagnostics))
    }
}
