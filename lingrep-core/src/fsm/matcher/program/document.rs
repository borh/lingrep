use std::collections::BTreeSet;

use super::{
    Assignments, Candidate, GraphBinding, MatchBudget, MatchResourceError,
    PREDICATE_SITE_EVALUATED_TOKEN, PredicateId, PredicateSession, Program, span_matches,
};
use crate::corpus::document_relations::{
    DocumentBinding, DocumentEdge, DocumentEndpoint, RelationTarget, SentenceRelationLinks,
    StoredRelation,
};
use crate::fsm::compiler::model::{
    BoundAnnotationConstraint, DocumentRelationFilter, ENTITY_MENTION_SPAN_KIND,
    ExecutionDefinition, RelationAnchor, SpanOperand,
};
use crate::token_match::{SentenceSpan, TokenSequence};

#[allow(clippy::too_many_arguments)]
pub(super) fn extend_assignments<S: TokenSequence + ?Sized>(
    budget: &mut MatchBudget<'_>,
    program: &Program,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    candidate: &Candidate,
    start: usize,
    spans: &[SentenceSpan],
    links: Option<&SentenceRelationLinks>,
    mut assignments: Assignments,
) -> Result<Assignments, MatchResourceError> {
    let definition: &ExecutionDefinition = &program.definition;
    for (constraint, peer_test) in definition
        .annotation_constraints
        .iter()
        .zip(&program.document_peer_tests)
        .filter(|(c, _)| c.uses_document_links())
    {
        let Some(links) = links else {
            return Ok(Assignments::default());
        };
        if assignments.is_empty() {
            break;
        }

        let named = constraint.document_bindings().next().is_some();
        let endpoint = PeerTest {
            tests: peer_test.as_deref(),
            predicates,
            tokens,
            spans,
            links,
        };
        let mut witnesses = BTreeSet::new();
        match constraint {
            BoundAnnotationConstraint::Relation { anchor, filter, .. } => {
                let absent =
                    filter.polarity == crate::fsm::compiler::model::RelationPolarity::Negative;
                let mut observed = links
                    .observed
                    .as_deref()
                    .is_some_and(|layers| layers.is_empty() || layers.contains(&filter.layer));
                if absent {
                    budget.work(&definition.name, spans.len())?;
                    if !spans.iter().any(|span| {
                        span_matches(filter.layer.span_kind(), anchor, candidate, start, span)
                    }) {
                        return Ok(Assignments::default());
                    }
                }
                for row in &links.edges {
                    budget.step(&definition.name)?;
                    observed |= row.annotation.layer == filter.layer;
                    if !matches_anchor(anchor, filter, row, links.sentence, candidate, start, spans)
                        || !endpoint.relation_passes(filter.anchor_end, row)
                    {
                        continue;
                    }
                    if absent {
                        return Ok(Assignments::default());
                    }
                    if !named {
                        witnesses.insert(Vec::new());
                        break;
                    }
                    if let Some(bindings) = witness(filter, row, &endpoint) {
                        budget.allocate(&definition.name, binding_bytes(&bindings))?;
                        witnesses.insert(bindings);
                    }
                }
                if absent {
                    if !observed {
                        return Ok(Assignments::default());
                    }
                    continue;
                }
            }
            BoundAnnotationConstraint::SharedEntity {
                anchor,
                membership,
                endpoint_name,
                ..
            } => {
                for peer in &links.peers {
                    budget.step(&definition.name)?;
                    if peer.membership != *membership
                        || !spans.get(peer.anchor_span as usize).is_some_and(|span| {
                            span_matches(ENTITY_MENTION_SPAN_KIND, anchor, candidate, start, span)
                        })
                        || !endpoint.head_passes(peer.sentence, peer.span)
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
                            endpoint: endpoint.span_endpoint(peer.sentence, peer.span),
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

/// A peer test and the sentences its endpoints can be read from.
struct PeerTest<'a, S: ?Sized> {
    tests: Option<&'a [PredicateId]>,
    predicates: &'a PredicateSession<'a>,
    tokens: &'a S,
    spans: &'a [SentenceSpan],
    links: &'a SentenceRelationLinks,
}

impl<S: TokenSequence + ?Sized> PeerTest<'_, S> {
    fn span_endpoint(&self, sentence_ordinal: u64, span_id: u32) -> DocumentEndpoint {
        fn describe<T: TokenSequence + ?Sized>(
            tokens: &T,
            id: u32,
        ) -> Option<crate::corpus::document_relations::EndpointSpan> {
            let span = tokens.spans().get(id as usize)?;
            Some(crate::corpus::document_relations::EndpointSpan {
                start: span.start,
                end: span.end,
                surface: crate::token_match::display_text(tokens, span.start..span.end),
            })
        }
        let span = if sentence_ordinal == self.links.sentence {
            describe(self.tokens, span_id)
        } else {
            self.links
                .peer_sentence(sentence_ordinal)
                .and_then(|tokens| describe(tokens, span_id))
        };
        DocumentEndpoint::Span {
            sentence_ordinal,
            span_id,
            span,
        }
    }

    /// Tests the endpoint at the other end from `anchor_end`.
    fn relation_passes(&self, anchor_end: RelationAnchor, row: &StoredRelation) -> bool {
        if self.tests.is_none() {
            return true;
        }
        match anchor_end {
            RelationAnchor::Target => {
                self.head_passes(row.source_sentence, row.annotation.source_span)
            }
            RelationAnchor::Source => match (&row.annotation.target, row.target_sentence) {
                (RelationTarget::Span { span, .. }, Some(sentence)) => {
                    self.head_passes(sentence, *span)
                }
                _ => false,
            },
        }
    }

    /// Whether the head word of span `span` in sentence `sentence` passes.
    fn head_passes(&self, sentence: u64, span: u32) -> bool {
        let Some(tests) = self.tests else {
            return true;
        };
        if sentence == self.links.sentence {
            return head_passes(tests, self.predicates, self.tokens, self.spans, span);
        }
        self.links.peer_sentence(sentence).is_some_and(|peer| {
            head_passes(
                tests,
                &self.predicates.unmemoized(),
                peer,
                peer.spans(),
                span,
            )
        })
    }
}

fn head_passes<T: TokenSequence + ?Sized>(
    tests: &[PredicateId],
    predicates: &PredicateSession<'_>,
    tokens: &T,
    spans: &[SentenceSpan],
    span: u32,
) -> bool {
    spans
        .get(span as usize)
        .and_then(|span| span.head)
        .is_some_and(|head| {
            tests.iter().any(|&test| {
                predicates.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(test, tokens, head)
            })
        })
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

fn witness<S: TokenSequence + ?Sized>(
    filter: &DocumentRelationFilter,
    row: &StoredRelation,
    peer: &PeerTest<'_, S>,
) -> Option<Vec<GraphBinding>> {
    let annotation = &row.annotation;
    let source = peer.span_endpoint(row.source_sentence, annotation.source_span);
    let target = match &annotation.target {
        RelationTarget::Span { span, .. } => peer.span_endpoint(row.target_sentence?, *span),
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
