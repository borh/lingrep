use std::collections::BTreeSet;

use super::{
    Candidate, GraphAssignment, GraphBinding, MatchBudget, MatchResourceError, span_matches,
};
use crate::corpus::document_relations::{
    DocumentBinding, DocumentEdge, DocumentEndpoint, RelationTarget, SentenceRelationLinks,
    StoredRelation,
};
use crate::fsm::compiler::model::{
    DocumentLinkFilter, DocumentLinkLayer, ExecutionDefinition, SpanConstraint,
};
use crate::token_match::SentenceSpan;

pub(super) fn extend_assignments(
    budget: &mut MatchBudget<'_>,
    definition: &ExecutionDefinition,
    candidate: &Candidate,
    start: usize,
    spans: &[SentenceSpan],
    links: Option<&SentenceRelationLinks>,
    mut assignments: Vec<GraphAssignment>,
) -> Result<Vec<GraphAssignment>, MatchResourceError> {
    for path in &definition.span_constraints {
        let Some(filter) = &path.document_link else {
            continue;
        };
        let Some(links) = links else {
            return Ok(Vec::new());
        };
        if assignments.is_empty() {
            break;
        }

        let named = filter.endpoint_name.is_some() || filter.edge_name.is_some();
        let mut witnesses = BTreeSet::new();
        match filter.layer {
            DocumentLinkLayer::Relation(_) => {
                for row in &links.edges {
                    budget.step(&definition.name)?;
                    if !matches_anchor(path, filter, row, links.sentence, candidate, start, spans) {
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
            DocumentLinkLayer::Entity(membership) => {
                for peer in &links.peers {
                    budget.step(&definition.name)?;
                    if peer.membership != membership
                        || !spans.get(peer.anchor_span as usize).is_some_and(|span| {
                            span_matches(path, &path.nodes[0], candidate, start, span)
                        })
                    {
                        continue;
                    }
                    let Some(name) = &filter.endpoint_name else {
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
        }
        if witnesses.is_empty() {
            return Ok(Vec::new());
        }
        if !named {
            continue;
        }

        let mut extended = Vec::new();
        for assignment in &assignments {
            for bindings in &witnesses {
                budget.assignment(
                    &definition.name,
                    assignment.estimated_bytes() + binding_bytes(bindings),
                )?;
                let mut joined = assignment.clone();
                joined.document.extend(bindings.iter().cloned());
                joined
                    .document
                    .sort_unstable_by(|left, right| left.name().cmp(right.name()));
                extended.push(joined);
            }
        }
        assignments = extended;
    }
    Ok(assignments)
}

fn matches_anchor(
    path: &SpanConstraint,
    filter: &DocumentLinkFilter,
    row: &StoredRelation,
    sentence: u64,
    candidate: &Candidate,
    start: usize,
    spans: &[SentenceSpan],
) -> bool {
    let edge = &row.annotation;
    if DocumentLinkLayer::Relation(edge.layer) != filter.layer
        || filter
            .label
            .as_ref()
            .is_some_and(|label| label != &edge.label)
        || !filter.properties.iter().all(|test| {
            let actual = match test.key.as_str() {
                "argument_type" => edge.argument_type.as_deref(),
                "mode" => edge.mode.as_deref(),
                "tag" => edge.tag.as_deref(),
                "optional" => edge
                    .optional
                    .map(|value| if value { "true" } else { "false" }),
                "explicit" => edge
                    .explicit
                    .map(|value| if value { "true" } else { "false" }),
                _ => None,
            };
            actual == Some(test.value.as_str())
        })
        || matches!(
            edge.target,
            RelationTarget::Unresolved { .. } | RelationTarget::ExcludedSpan { .. }
        )
    {
        return false;
    }
    let id = if filter.anchor_is_source && row.source_sentence == sentence {
        edge.source_span
    } else if !filter.anchor_is_source
        && row.target_sentence == Some(sentence)
        && let RelationTarget::Span { span, .. } = edge.target
    {
        span
    } else {
        return false;
    };
    spans
        .get(id as usize)
        .is_some_and(|span| span_matches(path, &path.nodes[0], candidate, start, span))
}

fn witness(filter: &DocumentLinkFilter, row: &StoredRelation) -> Option<Vec<GraphBinding>> {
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
        let endpoint = if filter.anchor_is_source {
            &target
        } else {
            &source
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
                _ => 0,
            })
            .sum::<usize>()
}
