use std::collections::BTreeSet;

use super::{Assignments, Candidate, GraphBinding, MatchBudget, MatchResourceError, span_matches};
use crate::corpus::document_relations::{
    DocumentBinding, DocumentEdge, DocumentEndpoint, RelationTarget, SentenceRelationLinks,
    StoredRelation,
};
use crate::fsm::compiler::model::{
    BoundAnnotationConstraint, DocumentRelationFilter, ENTITY_MENTION_SPAN_KIND,
    ExecutionDefinition, RelationAnchor, SpanOperand,
};
use crate::token_match::SentenceSpan;

pub(super) fn extend_assignments(
    budget: &mut MatchBudget<'_>,
    definition: &ExecutionDefinition,
    candidate: &Candidate,
    start: usize,
    spans: &[SentenceSpan],
    links: Option<&SentenceRelationLinks>,
    mut assignments: Assignments,
) -> Result<Assignments, MatchResourceError> {
    for constraint in definition
        .annotation_constraints
        .iter()
        .filter(|c| c.uses_document_links())
    {
        let Some(links) = links else {
            return Ok(Assignments::default());
        };
        if assignments.is_empty() {
            break;
        }

        let named = constraint.document_bindings().next().is_some();
        let mut witnesses = BTreeSet::new();
        match constraint {
            BoundAnnotationConstraint::Relation { anchor, filter } => {
                for row in &links.edges {
                    budget.step(&definition.name)?;
                    if !matches_anchor(anchor, filter, row, links.sentence, candidate, start, spans)
                    {
                        continue;
                    }
                    if !named {
                        witnesses.insert(Vec::new());
                        break;
                    }
                    if let Some(bindings) = witness(filter, row) {
                        budget.allocate(&definition.name, binding_bytes(&bindings))?;
                        witnesses.insert(bindings);
                    }
                }
            }
            BoundAnnotationConstraint::SharedEntity {
                anchor,
                membership,
                endpoint_name,
            } => {
                for peer in &links.peers {
                    budget.step(&definition.name)?;
                    if peer.membership != *membership
                        || !spans.get(peer.anchor_span as usize).is_some_and(|span| {
                            span_matches(ENTITY_MENTION_SPAN_KIND, anchor, candidate, start, span)
                        })
                    {
                        continue;
                    }
                    let Some(name) = endpoint_name else {
                        witnesses.insert(Vec::new());
                        break;
                    };
                    let bindings = vec![GraphBinding::Document {
                        name: name.clone(),
                        value: Box::new(DocumentBinding::Endpoint {
                            endpoint: DocumentEndpoint::Span {
                                sentence_ordinal: peer.sentence,
                                span_id: peer.span,
                            },
                        }),
                    }];
                    budget.allocate(&definition.name, binding_bytes(&bindings))?;
                    witnesses.insert(bindings);
                }
            }
            _ => continue,
        }
        if witnesses.is_empty() {
            return Ok(Assignments::default());
        }
        if !named {
            continue;
        }

        let mut extended = Vec::new();
        for assignment in assignments.iter() {
            for bindings in &witnesses {
                budget.assignment(
                    &definition.name,
                    assignment.estimated_bytes() + binding_bytes(bindings),
                )?;
                let mut joined = assignment.clone();
                joined.extra.extend(bindings.iter().cloned());
                joined.extra.sort();
                extended.push(joined);
            }
        }
        assignments = Assignments::Owned(extended);
    }
    Ok(assignments)
}

fn matches_anchor(
    anchor: &SpanOperand,
    filter: &DocumentRelationFilter,
    row: &StoredRelation,
    sentence: u64,
    candidate: &Candidate,
    start: usize,
    spans: &[SentenceSpan],
) -> bool {
    let edge = &row.annotation;
    if edge.layer != filter.layer
        || filter
            .label
            .as_ref()
            .is_some_and(|label| label != &edge.label)
        || !filter.properties.iter().all(|test| test.matches(edge))
        || matches!(
            edge.target,
            RelationTarget::Unresolved { .. } | RelationTarget::ExcludedSpan { .. }
        )
    {
        return false;
    }
    let id = match filter.anchor_end {
        RelationAnchor::Source if row.source_sentence == sentence => edge.source_span,
        RelationAnchor::Target if row.target_sentence == Some(sentence) => {
            let RelationTarget::Span { span, .. } = edge.target else {
                return false;
            };
            span
        }
        _ => return false,
    };
    spans
        .get(id as usize)
        .is_some_and(|span| span_matches(filter.layer.span_kind(), anchor, candidate, start, span))
}

fn witness(filter: &DocumentRelationFilter, row: &StoredRelation) -> Option<Vec<GraphBinding>> {
    let annotation = &row.annotation;
    let source = DocumentEndpoint::Span {
        sentence_ordinal: row.source_sentence,
        span_id: annotation.source_span,
    };
    let target = match &annotation.target {
        RelationTarget::Span { span, .. } => DocumentEndpoint::Span {
            sentence_ordinal: row.target_sentence?,
            span_id: *span,
        },
        RelationTarget::Referent { referent } => DocumentEndpoint::Referent {
            referent: referent.clone(),
        },
        RelationTarget::Unresolved { .. } | RelationTarget::ExcludedSpan { .. } => return None,
    };
    let mut bindings = Vec::new();
    if let Some(name) = &filter.endpoint_name {
        let endpoint = match filter.anchor_end {
            RelationAnchor::Source => &target,
            RelationAnchor::Target => &source,
        };
        bindings.push(GraphBinding::Document {
            name: name.clone(),
            value: Box::new(DocumentBinding::Endpoint {
                endpoint: endpoint.clone(),
            }),
        });
    }
    if let Some(name) = &filter.edge_name {
        bindings.push(GraphBinding::Document {
            name: name.clone(),
            value: Box::new(DocumentBinding::Edge {
                edge: Box::new(DocumentEdge {
                    edge_ordinal: row.edge_ordinal,
                    layer: annotation.layer,
                    label: annotation.label.clone(),
                    source,
                    target,
                    argument_type: annotation.argument_type.clone(),
                    mode: annotation.mode.clone(),
                    tag: annotation.tag.clone(),
                    explicit: annotation.explicit,
                    optional: annotation.optional,
                }),
            }),
        });
    }
    bindings.sort_unstable_by(|left, right| left.name().cmp(right.name()));
    Some(bindings)
}

pub(super) fn binding_bytes(bindings: &[GraphBinding]) -> usize {
    std::mem::size_of_val(bindings)
        + bindings
            .iter()
            .map(|binding| match binding {
                GraphBinding::Document { name, value } => {
                    super::compact_string_heap_bytes(name) + value.resident_bytes()
                }
                GraphBinding::Count { name, .. } => super::compact_string_heap_bytes(name),
                _ => 0,
            })
            .sum::<usize>()
}
