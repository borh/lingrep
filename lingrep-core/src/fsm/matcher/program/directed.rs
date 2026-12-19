use super::{
    Candidate, CaptureId, ExecutionDefinition, ExecutionExpr, MatchBudget, MatchResourceError,
    PREDICATE_SITE_EVALUATED_TOKEN, PredicateId, PredicateSession, RuntimeExpr, RuntimeRelation,
    SentenceGraphIndex, TokenSequence, relation_label_matches,
};

const MAX_OPERANDS: usize = 4;

#[derive(Clone, Copy)]
struct Operand {
    capture: CaptureId,
    predicate: PredicateId,
}

#[derive(Clone)]
pub(super) struct Plan {
    operands: Box<[Operand]>,
    any_order: bool,
    topology: Topology,
}

#[derive(Clone, Copy)]
enum Topology {
    Crossing { reversed: bool },
    SharedCapture,
    Independent,
}

pub(super) struct Search<'a, S: ?Sized> {
    plan: &'a Plan,
    pattern: &'a str,
    relations: &'a [RuntimeRelation],
    tokens: &'a S,
    index: &'a SentenceGraphIndex<'a>,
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
    Children(&'a [u32]),
}

impl Plan {
    pub(super) fn compile(
        definition: &ExecutionDefinition,
        runtime: &RuntimeExpr,
        edges: &[RuntimeRelation],
        capture_count: usize,
    ) -> Option<Self> {
        if edges.is_empty()
            || !definition.enhanced_relations.is_empty()
            || !definition.node_constraints.is_empty()
            || !definition.annotation_constraints.is_empty()
            || !definition.measures.is_empty()
            || definition.interpretation.is_some()
        {
            return None;
        }
        let (any_order, operands) = match (&definition.expr, runtime) {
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
        if operands.len() != capture_count {
            return None;
        }

        let mut connected = [false; MAX_OPERANDS];
        let mut shared = false;
        for edge in edges {
            let capture = edge.positive_dependent()?;
            if capture == edge.head {
                return None;
            }
            for endpoint in [edge.head, capture] {
                shared |= std::mem::replace(connected.get_mut(endpoint.index())?, true);
            }
        }
        let topology = if shared {
            Topology::SharedCapture
        } else if let ([a, b, c, d], [left, right]) = (operands.as_slice(), edges)
            && !any_order
        {
            let joins = |edge: &RuntimeRelation, l: Operand, r: Operand| {
                edge.positive_dependent().is_some_and(|capture| {
                    (edge.head == l.capture && capture == r.capture)
                        || (edge.head == r.capture && capture == l.capture)
                })
            };
            if joins(left, *a, *c) && joins(right, *b, *d) {
                Topology::Crossing { reversed: false }
            } else if joins(left, *b, *d) && joins(right, *a, *c) {
                Topology::Crossing { reversed: true }
            } else {
                Topology::Independent
            }
        } else {
            Topology::Independent
        };
        Some(Self {
            operands: operands.into_boxed_slice(),
            any_order,
            topology,
        })
    }

    pub(super) fn search<'a, S: TokenSequence + ?Sized>(
        &'a self,
        pattern: &'a str,
        relations: &'a [RuntimeRelation],
        tokens: &'a S,
        index: &'a SentenceGraphIndex<'a>,
    ) -> Search<'a, S> {
        Search {
            plan: self,
            pattern,
            relations,
            tokens,
            index,
        }
    }
}

impl<S: TokenSequence + ?Sized> Search<'_, S> {
    fn parent(&self, dependent: usize) -> Option<usize> {
        self.index.basic_parent[dependent].map(|(head, _)| head)
    }

    fn partners(&self, word: usize, is_head: bool) -> impl Iterator<Item = usize> + '_ {
        let (children, parent) = if is_head {
            (self.index.basic_children(word), None)
        } else {
            (&[][..], self.parent(word))
        };
        children
            .iter()
            .rev()
            .map(|&child| child as usize)
            .chain(parent)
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
        reversed: bool,
        predicates: &PredicateSession<'_>,
        start: usize,
        budget: &mut MatchBudget<'_>,
    ) -> Result<Option<Candidate>, MatchResourceError> {
        let first = &self.relations[usize::from(reversed)];
        let second = &self.relations[usize::from(!reversed)];
        let first_is_head = first.head == self.plan.operands[0].capture;
        let second_is_head = second.head == self.plan.operands[1].capture;
        let mut best = None;
        for middle_end in self
            .partners(start, first_is_head)
            .take_while(|&end| end > start + 1)
        {
            budget.candidate_search(self.pattern, 1, 0)?;
            let (dependent, head) = if first_is_head {
                (middle_end, start)
            } else {
                (start, middle_end)
            };
            if !self.edge_matches(first, dependent, head) {
                continue;
            }

            let mut best_for_edge = best;
            for middle_start in (start + 1..middle_end).rev() {
                budget.candidate_search(self.pattern, 1, 0)?;
                for end in self.partners(middle_start, second_is_head) {
                    budget.candidate_search(self.pattern, 1, 0)?;
                    let assignment = (end, middle_start, middle_end);
                    if end <= middle_end || best_for_edge.is_some_and(|known| assignment <= known) {
                        break;
                    }
                    let (dependent, head) = if second_is_head {
                        (end, middle_start)
                    } else {
                        (middle_start, end)
                    };
                    if self.edge_matches(second, dependent, head)
                        && self.matches_operand(predicates, self.plan.operands[1], middle_start)
                        && self.matches_operand(predicates, self.plan.operands[3], end)
                    {
                        best_for_edge = Some(assignment);
                        break;
                    }
                }
            }
            if best_for_edge != best
                && self.matches_operand(predicates, self.plan.operands[2], middle_end)
            {
                best = best_for_edge;
            }
        }
        let Some((end, middle_start, middle_end)) = best else {
            return Ok(None);
        };
        if !self.matches_operand(predicates, self.plan.operands[0], start) {
            return Ok(None);
        }
        let mut slots = vec![None; MAX_OPERANDS];
        for (operand, word) in self
            .plan
            .operands
            .iter()
            .zip([start, middle_start, middle_end, end])
        {
            slots[operand.capture.index()] = Some((word, word + 1));
        }
        Ok(Some(Candidate {
            position: end + 1,
            slots,
            history: Vec::new(),
            any_order_branches: Vec::new(),
        }))
    }

    pub(super) fn candidates(
        &self,
        predicates: &PredicateSession<'_>,
        start: usize,
        budget: &mut MatchBudget<'_>,
    ) -> Result<Vec<Candidate>, MatchResourceError> {
        if let Topology::Crossing { reversed } = self.plan.topology {
            let candidate = self.crossing_candidate(reversed, predicates, start, budget)?;
            budget.candidate_search(
                self.pattern,
                1,
                candidate.as_ref().map_or(0, Candidate::estimated_bytes),
            )?;
            #[cfg(feature = "bench-instrumentation")]
            if candidate.is_some() {
                predicates.record_candidates(1, 1);
            }
            return Ok(candidate.into_iter().collect());
        }
        let mut found = Vec::new();
        if matches!(self.plan.topology, Topology::SharedCapture) {
            self.walk::<true>(predicates, Partial::default(), start, &mut found, budget)?;
        } else {
            self.walk::<false>(predicates, Partial::default(), start, &mut found, budget)?;
        }
        Ok(found)
    }

    fn walk<const DERIVE: bool>(
        &self,
        predicates: &PredicateSession<'_>,
        partial: Partial,
        minimum: usize,
        found: &mut Vec<Candidate>,
        budget: &mut MatchBudget<'_>,
    ) -> Result<(), MatchResourceError> {
        if partial.depth == self.plan.operands.len() {
            let candidate = Candidate {
                position: minimum,
                slots: partial.positions[..self.plan.operands.len()]
                    .iter()
                    .map(|word| word.map(|word| (word, word + 1)))
                    .collect(),
                history: Vec::new(),
                any_order_branches: if self.plan.any_order {
                    vec![partial.order[..partial.depth].into()]
                } else {
                    Vec::new()
                },
            };
            budget.candidate_search(self.pattern, 0, candidate.estimated_bytes())?;
            found.push(candidate);
            #[cfg(feature = "bench-instrumentation")]
            predicates.record_candidates(1, 1);
            return Ok(());
        }

        let next = if self.plan.any_order {
            0..self.plan.operands.len()
        } else {
            partial.depth..partial.depth + 1
        };
        for index in next {
            let operand = self.plan.operands[index];
            if partial.positions[operand.capture.index()].is_some() {
                continue;
            }
            let mut place = |position, constrained: bool| -> Result<(), MatchResourceError> {
                budget.candidate_search(self.pattern, 1, 0)?;
                if (!constrained || self.relations_hold(operand.capture, position, &partial))
                    && (partial.depth + 1 == self.plan.operands.len()
                        || self.partners_can_follow(operand.capture, position, &partial))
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
                    self.walk::<DERIVE>(predicates, next, position + 1, found, budget)?;
                }
                Ok(())
            };
            if partial.depth == 0 {
                place(minimum, false)?;
                continue;
            }
            // For unrestricted gaps, evaluate later positions first; publication
            // keeps the first assignment when two candidates share an end.
            match self.positions::<DERIVE>(operand.capture, &partial) {
                Positions::Any => (minimum..self.tokens.len())
                    .rev()
                    .try_for_each(|position| place(position, false))?,
                Positions::Parent(parent) => {
                    if let Some(parent) = parent.filter(|&parent| parent >= minimum) {
                        place(parent, true)?;
                    }
                }
                Positions::Children(children) => {
                    for child in children
                        .iter()
                        .rev()
                        .map(|&child| child as usize)
                        .take_while(|&child| child >= minimum)
                    {
                        place(child, true)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn positions<const DERIVE: bool>(
        &self,
        capture: CaptureId,
        partial: &Partial,
    ) -> Positions<'_> {
        for relation in self.relations {
            let Some(dependent) = relation.positive_dependent() else {
                continue;
            };
            if capture == relation.head {
                if let Some(dependent) = partial.positions[dependent.index()] {
                    return Positions::Parent(self.parent(dependent));
                }
            } else if capture == dependent
                && let Some(head) = partial.positions[relation.head.index()]
            {
                return Positions::Children(self.index.basic_children(head));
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
        if let Some(position) = self.determined(capture, partial, self.plan.operands.len()) {
            return Positions::Parent(position);
        }
        for relation in self.relations {
            let Some(dependent) = relation.positive_dependent() else {
                continue;
            };
            if capture == dependent
                && let Some(head) =
                    self.determined(relation.head, partial, self.plan.operands.len())
            {
                return Positions::Children(
                    head.map_or(&[], |head| self.index.basic_children(head)),
                );
            }
        }
        Positions::Any
    }

    /// `Some(Some(position))` specifies the only possible position.
    /// `Some(None)` means no position satisfies the constraints. `None`
    /// means the placed captures leave the position undetermined.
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
            let dependent = relation.positive_dependent()?;
            if relation.head != capture {
                return None;
            }
            let dependent = self.determined(dependent, partial, depth - 1)?;
            Some(dependent.and_then(|dependent| self.parent(dependent)))
        })
    }

    fn relations_hold(&self, capture: CaptureId, position: usize, partial: &Partial) -> bool {
        self.relations.iter().all(|relation| {
            relation.allows_placement(
                capture,
                position,
                |id| partial.positions[id.index()],
                |dependent, head| self.edge_matches(relation, dependent, head),
            )
        })
    }

    /// Whether each unplaced capture that shares an edge with `capture` can
    /// still be placed after `position`, where every later placement goes.
    fn partners_can_follow(&self, capture: CaptureId, position: usize, partial: &Partial) -> bool {
        self.relations.iter().all(|relation| {
            let Some(dependent) = relation.positive_dependent() else {
                return true;
            };
            if capture == relation.head {
                partial.positions[dependent.index()].is_some()
                    || self
                        .index
                        .basic_children(position)
                        .last()
                        .is_some_and(|&child| child as usize > position)
            } else if capture == dependent {
                partial.positions[relation.head.index()].is_some()
                    || self.parent(position).is_some_and(|head| head > position)
            } else {
                true
            }
        })
    }

    fn edge_matches(&self, relation: &RuntimeRelation, dependent: usize, head: usize) -> bool {
        self.index.basic_parent[dependent].is_some_and(|(parent, label)| {
            parent == head && relation_label_matches(&relation.labels, label)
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
