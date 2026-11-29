use super::{
    AttributeValueRef, Candidate, CaptureId, ExecutionExpr, PREDICATE_SITE_EVALUATED_TOKEN,
    PredicateId, PredicateSession, Program, RelationPolarity, RuntimeExpr, RuntimeRelation,
    RuntimeRelationTarget, TokenSequence, relation_label_matches,
};

const MAX_OPERANDS: usize = 4;

#[derive(Clone, Copy)]
struct Operand {
    capture: CaptureId,
    predicate: PredicateId,
}

pub(super) struct Search<'a, S: ?Sized> {
    operands: Vec<Operand>,
    any_order: bool,
    relations: &'a [RuntimeRelation],
    tokens: &'a S,
    incoming: Vec<Option<IncomingEdge<'a>>>,
    children: Vec<Vec<usize>>,
    crossing: Option<Crossing<'a>>,
    /// Whether two edges have a capture in common, so that a placed capture
    /// can constrain one it has no edge to. Selects the `walk` instance.
    edges_share_captures: bool,
}

struct Crossing<'a> {
    first: &'a RuntimeRelation,
    second: &'a RuntimeRelation,
}

#[derive(Clone, Copy)]
struct IncomingEdge<'a> {
    head: usize,
    label: &'a str,
}

#[derive(Clone, Copy, Default)]
struct Partial {
    positions: [Option<usize>; MAX_OPERANDS],
    order: [usize; MAX_OPERANDS],
    depth: usize,
}

enum Positions<'a> {
    Any,
    Parent(Option<usize>),
    Children(&'a [usize]),
}

impl<'a, S: TokenSequence + ?Sized> Search<'a, S> {
    pub(super) fn for_sentence(program: &'a Program, tokens: &'a S) -> Option<Self> {
        #[cfg(test)]
        if super::tests::UNPRUNED_ORACLE.get() {
            return None;
        }
        let definition = &program.definition;
        if program.relations.is_empty()
            || !program.enhanced_relations.is_empty()
            || !program.node_constraints.is_empty()
            || !definition.span_constraints.is_empty()
            || !program.measures.is_empty()
            || definition.interpretation.is_some()
        {
            return None;
        }
        let edges = &program.relations;
        if !edges.iter().all(|relation| {
            matches!(
                relation.target,
                RuntimeRelationTarget::Captured {
                    capture,
                    polarity: RelationPolarity::Positive,
                } if relation.head != capture
            )
        }) {
            return None;
        }
        let (any_order, operands) = match (&definition.expr, &program.runtime) {
            (ExecutionExpr::Sequence(source), RuntimeExpr::Sequence(runtime))
                if source.len() == runtime.len()
                    && matches!(source.len(), 3 | 5 | 7)
                    && source.iter().skip(1).step_by(2).all(is_wildcard_gap) =>
            {
                (
                    false,
                    runtime
                        .iter()
                        .step_by(2)
                        .map(operand)
                        .collect::<Option<Vec<_>>>()?,
                )
            }
            (ExecutionExpr::AnyOrder { .. }, RuntimeExpr::AnyOrder(runtime))
                if (2..=MAX_OPERANDS).contains(&runtime.len()) =>
            {
                (
                    true,
                    runtime.iter().map(operand).collect::<Option<Vec<_>>>()?,
                )
            }
            _ => return None,
        };
        let mut seen = [false; MAX_OPERANDS];
        for operand in &operands {
            let index = operand.capture.index();
            if index >= operands.len() || std::mem::replace(&mut seen[index], true) {
                return None;
            }
        }
        if operands.len() != program.captures.len() {
            return None;
        }

        let mut incoming = Vec::with_capacity(tokens.len());
        let mut children = vec![Vec::new(); tokens.len()];
        for word in 0..tokens.len() {
            let edge = match (
                tokens.value_locator(word, &edges[0].head_attribute),
                tokens.value_locator(word, &edges[0].relation_attribute),
            ) {
                (Some(AttributeValueRef::Scalar(head)), Some(AttributeValueRef::Scalar(label))) => {
                    head.parse::<usize>()
                        .ok()
                        .and_then(|head| head.checked_sub(1))
                        .filter(|&head| head < tokens.len())
                        .map(|head| IncomingEdge { head, label })
                }
                _ => None,
            };
            incoming.push(edge);
            if let Some(edge) = edge {
                children[edge.head].push(word);
            }
        }
        let mut search = Self {
            operands,
            any_order,
            relations: edges,
            tokens,
            incoming,
            children,
            crossing: None,
            edges_share_captures: edges.iter().enumerate().any(|(index, edge)| {
                edges[index + 1..].iter().any(|other| {
                    let ends = |relation: &RuntimeRelation| match relation.target {
                        RuntimeRelationTarget::Captured { capture, .. } => {
                            [Some(relation.head), Some(capture)]
                        }
                        _ => [Some(relation.head), None],
                    };
                    ends(edge)
                        .into_iter()
                        .flatten()
                        .any(|capture| ends(other).contains(&Some(capture)))
                })
            }),
        };
        search.crossing = search.crossing_relations();
        Some(search)
    }

    fn crossing_relations(&self) -> Option<Crossing<'a>> {
        let [a, b, c, d] = self.operands.as_slice() else {
            return None;
        };
        if self.any_order || self.relations.len() != 2 {
            return None;
        }
        let edge_between = |left: Operand, right: Operand| {
            self.relations.iter().find(|edge| {
                matches!(edge.target, RuntimeRelationTarget::Captured { capture, .. }
                    if (edge.head == left.capture && capture == right.capture)
                        || (edge.head == right.capture && capture == left.capture))
            })
        };
        let first = edge_between(*a, *c)?;
        let second = edge_between(*b, *d)?;
        Some(Crossing { first, second })
    }

    fn matches_operand(
        &self,
        predicates: &PredicateSession<'_>,
        operand: Operand,
        position: usize,
    ) -> bool {
        predicates.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(
            operand.predicate,
            self.tokens,
            position,
        )
    }

    fn crossing_candidate(
        &self,
        crossing: &Crossing<'_>,
        predicates: &PredicateSession<'_>,
        start: usize,
    ) -> Option<Candidate> {
        let first_is_head = crossing.first.head == self.operands[0].capture;
        let second_is_head = crossing.second.head == self.operands[1].capture;
        let first_parent = self.incoming[start].map(|edge| edge.head);
        let first_ends = if first_is_head {
            self.children[start].as_slice()
        } else {
            first_parent.as_slice()
        };

        let mut best = None;
        for &middle_end in first_ends.iter().rev().take_while(|&&end| end > start + 1) {
            let (dependent, head) = if first_is_head {
                (middle_end, start)
            } else {
                (start, middle_end)
            };
            if !self.edge_matches(crossing.first, dependent, head) {
                continue;
            }

            let mut best_for_edge = best;
            for middle_start in (start + 1..middle_end).rev() {
                let second_parent = self.incoming[middle_start].map(|edge| edge.head);
                let second_ends = if second_is_head {
                    self.children[middle_start].as_slice()
                } else {
                    second_parent.as_slice()
                };
                for &end in second_ends.iter().rev() {
                    let assignment = (end, middle_start, middle_end);
                    if end <= middle_end || best_for_edge.is_some_and(|known| assignment <= known) {
                        break;
                    }
                    let (dependent, head) = if second_is_head {
                        (end, middle_start)
                    } else {
                        (middle_start, end)
                    };
                    if self.edge_matches(crossing.second, dependent, head)
                        && self.matches_operand(predicates, self.operands[1], middle_start)
                        && self.matches_operand(predicates, self.operands[3], end)
                    {
                        best_for_edge = Some(assignment);
                        break;
                    }
                }
            }
            if best_for_edge != best
                && self.matches_operand(predicates, self.operands[2], middle_end)
            {
                best = best_for_edge;
            }
        }
        let (end, middle_start, middle_end) = best?;
        if !self.matches_operand(predicates, self.operands[0], start) {
            return None;
        }
        let mut slots = vec![None; MAX_OPERANDS];
        for (operand, word) in self
            .operands
            .iter()
            .zip([start, middle_start, middle_end, end])
        {
            slots[operand.capture.index()] = Some((word, word + 1));
        }
        Some(Candidate {
            position: end + 1,
            slots,
            any_order_branches: Vec::new(),
        })
    }

    pub(super) fn candidates(
        &self,
        predicates: &PredicateSession<'_>,
        start: usize,
    ) -> Vec<Candidate> {
        if let Some(crossing) = &self.crossing {
            let candidate = self.crossing_candidate(crossing, predicates, start);
            #[cfg(feature = "bench-instrumentation")]
            if candidate.is_some() {
                predicates.record_candidates(1, 1);
            }
            return candidate.into_iter().collect();
        }
        let mut found = Vec::new();
        if self.edges_share_captures {
            self.walk::<true>(predicates, Partial::default(), start, &mut found);
        } else {
            self.walk::<false>(predicates, Partial::default(), start, &mut found);
        }
        found
    }

    fn walk<const DERIVE: bool>(
        &self,
        predicates: &PredicateSession<'_>,
        partial: Partial,
        minimum: usize,
        found: &mut Vec<Candidate>,
    ) {
        if partial.depth == self.operands.len() {
            found.push(Candidate {
                position: minimum,
                slots: partial.positions[..self.operands.len()]
                    .iter()
                    .map(|word| word.map(|word| (word, word + 1)))
                    .collect(),
                any_order_branches: if self.any_order {
                    vec![partial.order[..partial.depth].into()]
                } else {
                    Vec::new()
                },
            });
            #[cfg(feature = "bench-instrumentation")]
            predicates.record_candidates(1, 1);
            return;
        }

        let next = if self.any_order {
            0..self.operands.len()
        } else {
            partial.depth..partial.depth + 1
        };
        for index in next {
            let operand = self.operands[index];
            if partial.positions[operand.capture.index()].is_some() {
                continue;
            }
            let mut place = |position, constrained: bool| {
                if (!constrained || self.relations_hold(operand.capture, position, &partial))
                    && self.partners_can_follow(operand.capture, position, &partial)
                    && predicates.matches_at_site::<PREDICATE_SITE_EVALUATED_TOKEN, _>(
                        operand.predicate,
                        self.tokens,
                        position,
                    )
                {
                    let mut next = partial;
                    next.positions[operand.capture.index()] = Some(position);
                    next.order[next.depth] = index;
                    next.depth += 1;
                    self.walk::<DERIVE>(predicates, next, position + 1, found);
                }
            };
            if partial.depth == 0 {
                place(minimum, false);
                continue;
            }
            // Unrestricted gaps try later positions first. Publication keeps
            // the first assignment when two candidates have the same end.
            match self.positions::<DERIVE>(operand.capture, &partial) {
                Positions::Any => (minimum..self.tokens.len())
                    .rev()
                    .for_each(|position| place(position, false)),
                Positions::Parent(parent) => {
                    if let Some(parent) = parent.filter(|&parent| parent >= minimum) {
                        place(parent, true);
                    }
                }
                Positions::Children(children) => {
                    for &child in children.iter().rev().take_while(|&&child| child >= minimum) {
                        place(child, true);
                    }
                }
            }
        }
    }

    fn positions<const DERIVE: bool>(
        &self,
        capture: CaptureId,
        partial: &Partial,
    ) -> Positions<'_> {
        for relation in self.relations {
            let RuntimeRelationTarget::Captured {
                capture: dependent, ..
            } = relation.target
            else {
                continue;
            };
            if capture == relation.head {
                if let Some(dependent) = partial.positions[dependent.index()] {
                    return Positions::Parent(self.incoming[dependent].map(|edge| edge.head));
                }
            } else if capture == dependent
                && let Some(head) = partial.positions[relation.head.index()]
            {
                return Positions::Children(&self.children[head]);
            }
        }
        if DERIVE {
            self.derived_positions(capture, partial)
        } else {
            Positions::Any
        }
    }

    /// The positions left for a capture none of whose edges has its other end
    /// placed, derived through unplaced intermediate captures.
    fn derived_positions(&self, capture: CaptureId, partial: &Partial) -> Positions<'_> {
        if let Some(position) = self.determined(capture, partial, self.operands.len()) {
            return Positions::Parent(position);
        }
        for relation in self.relations {
            let RuntimeRelationTarget::Captured {
                capture: dependent, ..
            } = relation.target
            else {
                continue;
            };
            if capture == dependent
                && let Some(head) = self.determined(relation.head, partial, self.operands.len())
            {
                return Positions::Children(head.map_or(&[], |head| &self.children[head]));
            }
        }
        Positions::Any
    }

    /// The only position the placed captures leave for `capture`: its own when
    /// placed, otherwise the head of a dependent whose position is determined.
    /// The inner `None` means no position satisfies the edges; the outer one
    /// that the placed captures do not determine it. `depth` bounds the walk
    /// along a cycle of edges.
    fn determined(
        &self,
        capture: CaptureId,
        partial: &Partial,
        depth: usize,
    ) -> Option<Option<usize>> {
        if let Some(position) = partial.positions[capture.index()] {
            return Some(Some(position));
        }
        if depth == 0 {
            return None;
        }
        self.relations.iter().find_map(|relation| {
            let RuntimeRelationTarget::Captured {
                capture: dependent, ..
            } = relation.target
            else {
                return None;
            };
            if relation.head != capture {
                return None;
            }
            let dependent = self.determined(dependent, partial, depth - 1)?;
            Some(dependent.and_then(|dependent| self.incoming[dependent].map(|edge| edge.head)))
        })
    }

    fn relations_hold(&self, capture: CaptureId, position: usize, partial: &Partial) -> bool {
        self.relations.iter().all(|relation| {
            let RuntimeRelationTarget::Captured {
                capture: dependent, ..
            } = relation.target
            else {
                return true;
            };
            if capture == relation.head {
                partial.positions[dependent.index()]
                    .is_none_or(|dependent| self.edge_matches(relation, dependent, position))
            } else if capture == dependent {
                partial.positions[relation.head.index()]
                    .is_none_or(|head| self.edge_matches(relation, position, head))
            } else {
                true
            }
        })
    }

    /// Whether each unplaced capture that shares an edge with `capture` can
    /// still be placed after `position`, where every later placement goes.
    fn partners_can_follow(&self, capture: CaptureId, position: usize, partial: &Partial) -> bool {
        self.relations.iter().all(|relation| {
            let RuntimeRelationTarget::Captured {
                capture: dependent, ..
            } = relation.target
            else {
                return true;
            };
            if capture == relation.head {
                partial.positions[dependent.index()].is_some()
                    || self.children[position]
                        .last()
                        .is_some_and(|&child| child > position)
            } else if capture == dependent {
                partial.positions[relation.head.index()].is_some()
                    || self.incoming[position].is_some_and(|edge| edge.head > position)
            } else {
                true
            }
        })
    }

    fn edge_matches(&self, relation: &RuntimeRelation, dependent: usize, head: usize) -> bool {
        self.incoming[dependent].is_some_and(|edge| {
            edge.head == head && relation_label_matches(&relation.labels, edge.label)
        })
    }
}

fn operand(expr: &RuntimeExpr) -> Option<Operand> {
    let RuntimeExpr::Capture { id, expr, .. } = expr else {
        return None;
    };
    let RuntimeExpr::Token(predicate) = &**expr else {
        return None;
    };
    Some(Operand {
        capture: *id,
        predicate: *predicate,
    })
}

fn is_wildcard_gap(expr: &ExecutionExpr) -> bool {
    matches!(
        expr,
        ExecutionExpr::Repeat { expr, min: 0, max: None }
            if matches!(&**expr, ExecutionExpr::Token(predicate) if predicate.is_empty())
    )
}
