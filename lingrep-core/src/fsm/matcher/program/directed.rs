use super::{
    AttributeValueRef, Candidate, CaptureId, ExecutionExpr, PREDICATE_SITE_EVALUATED_TOKEN,
    PredicateId, PredicateSession, Program, RelationPolarity, RuntimeExpr, RuntimeRelation,
    RuntimeRelationTarget, TokenSequence, relation_matches_token,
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
    parents: Vec<Option<usize>>,
    children: Vec<Vec<usize>>,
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
                    polarity: RelationPolarity::Positive,
                    ..
                }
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

        let mut parents = Vec::with_capacity(tokens.len());
        let mut children = vec![Vec::new(); tokens.len()];
        for word in 0..tokens.len() {
            let parent = match (
                tokens.value_locator(word, &edges[0].head_attribute),
                tokens.value_locator(word, &edges[0].relation_attribute),
            ) {
                (Some(AttributeValueRef::Scalar(head)), Some(AttributeValueRef::Scalar(_))) => head
                    .parse::<usize>()
                    .ok()
                    .and_then(|head| head.checked_sub(1))
                    .filter(|&head| head < tokens.len()),
                _ => None,
            };
            parents.push(parent);
            if let Some(parent) = parent {
                children[parent].push(word);
            }
        }
        Some(Self {
            operands,
            any_order,
            relations: edges,
            tokens,
            parents,
            children,
        })
    }

    pub(super) fn candidates(
        &self,
        predicates: &PredicateSession<'_>,
        start: usize,
    ) -> Vec<Candidate> {
        let mut found = Vec::new();
        self.walk(predicates, Partial::default(), start, &mut found);
        found
    }

    fn walk(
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
            let mut place = |position| {
                if self.relations_hold(operand.capture, position, &partial)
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
                    self.walk(predicates, next, position + 1, found);
                }
            };
            if partial.depth == 0 {
                place(minimum);
                continue;
            }
            // Unrestricted gaps try later positions first. Publication keeps
            // the first assignment when two candidates have the same end.
            match self.positions(operand.capture, &partial) {
                Positions::Any => (minimum..self.tokens.len()).rev().for_each(place),
                Positions::Parent(parent) => {
                    if let Some(parent) = parent.filter(|&parent| parent >= minimum) {
                        place(parent);
                    }
                }
                Positions::Children(children) => {
                    for &child in children.iter().rev().take_while(|&&child| child >= minimum) {
                        place(child);
                    }
                }
            }
        }
    }

    fn positions(&self, capture: CaptureId, partial: &Partial) -> Positions<'_> {
        for relation in self.relations {
            let RuntimeRelationTarget::Captured {
                capture: dependent, ..
            } = relation.target
            else {
                continue;
            };
            if capture == relation.head {
                if let Some(dependent) = partial.positions[dependent.index()] {
                    return Positions::Parent(self.parents[dependent]);
                }
            } else if capture == dependent
                && let Some(head) = partial.positions[relation.head.index()]
            {
                return Positions::Children(&self.children[head]);
            }
        }
        Positions::Any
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
                partial.positions[dependent.index()].is_none_or(|dependent| {
                    relation_matches_token(relation, self.tokens, dependent, position)
                })
            } else if capture == dependent {
                partial.positions[relation.head.index()].is_none_or(|head| {
                    relation_matches_token(relation, self.tokens, position, head)
                })
            } else {
                true
            }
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
