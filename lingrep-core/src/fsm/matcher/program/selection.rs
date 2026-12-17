use super::{
    Assignments, Candidate, CandidateChecks, EarlierStarts, GraphAssignment, GraphBinding,
    MatchBudget, MatchResourceError, PredicateSession, TokenSequence, measure,
};
use crate::fsm::compiler::InspectionPlan;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct AcceptedCandidate {
    pub(super) candidate: Candidate,
    pub(super) assignments: Assignments,
    pub(super) counts: Vec<GraphBinding>,
}

pub(super) struct Selection {
    inspection: InspectionPlan,
    accepted: Vec<AcceptedCandidate>,
    measured: Vec<Option<Vec<GraphBinding>>>,
}

impl<'a, S: TokenSequence + ?Sized> CandidateChecks<'a, S> {
    pub(super) fn select(
        &mut self,
        start: usize,
        candidates: Vec<Candidate>,
        earlier: &mut EarlierStarts,
        observations: &mut measure::Observations<'a>,
        predicates: &PredicateSession<'_>,
        budget: &mut MatchBudget<'_>,
    ) -> Result<Selection, MatchResourceError> {
        let program = self.program;
        let inspection = program.definition.inspection;
        let mut accepted = Vec::new();
        for candidate in candidates {
            // A definition that drops nested matches drops a candidate
            // that a span published from an earlier start extends past,
            // whichever branch selection it belongs to.
            if candidate.position <= start
                || (program.drops_nested && earlier.extends_past(candidate.position))
            {
                continue;
            }
            let mut counts = Vec::new();
            let assignments =
                self.assignments(predicates, budget, &candidate, start, &mut counts)?;
            if !assignments.is_empty() {
                accepted.push(AcceptedCandidate {
                    candidate,
                    assignments,
                    counts,
                });
            }
        }
        accepted.sort_by_key(|hit| std::cmp::Reverse(hit.candidate.position));
        if let Some(longest) = accepted.first() {
            earlier.publish(longest.candidate.position);
        }
        let mut measured = Vec::new();
        if !program.measures.is_empty() {
            budget.work(&program.definition.name, accepted.len())?;
            let keep_readings = program.definition.interpretation.is_some()
                || inspection.witnesses.keeps_derivations();
            let mut longest = BTreeMap::new();
            for hit in &accepted {
                let candidate = &hit.candidate;
                let key = candidate.selection_key(inspection);
                let keep = match longest.get(&key) {
                    None => {
                        longest.insert(key, candidate.position);
                        true
                    }
                    Some(&end) => keep_readings && end == candidate.position,
                };
                measured.push(if keep {
                    Some(program.measure(
                        candidate,
                        start,
                        observations,
                        predicates,
                        self.tokens,
                        budget,
                    )?)
                } else {
                    None
                });
            }
        }
        Ok(Selection {
            inspection,
            accepted,
            measured,
        })
    }
}

impl Candidate {
    fn selection_key(&self, inspection: InspectionPlan) -> (&[Box<[usize]>], Option<usize>) {
        (
            &self.any_order_branches,
            inspection.candidates.then_some(self.position),
        )
    }
}

impl Selection {
    // Keep the longest end per branch. Tied readings with different measures
    // or requested histories are separate records, in evaluation order.
    pub(super) fn records(
        &self,
    ) -> impl Iterator<Item = (&AcceptedCandidate, Option<&[GraphBinding]>)> {
        let mut selected = BTreeMap::new();
        let mut seen = BTreeSet::new();
        self.accepted
            .iter()
            .enumerate()
            .filter_map(move |(index, hit)| {
                let candidate = &hit.candidate;
                let measures = self.measured.get(index).and_then(Option::as_deref);
                if self.accepted.len() == 1 {
                    return Some((hit, measures));
                }
                let key = candidate.selection_key(self.inspection);
                let history = self
                    .inspection
                    .witnesses
                    .keeps_derivations()
                    .then_some(&candidate.history);
                if history.is_some()
                    && *selected.entry(key).or_insert(candidate.position) != candidate.position
                {
                    return None;
                }
                if !self.measured.is_empty() && measures.is_none() {
                    return None;
                }
                seen.insert((key, measures, history))
                    .then_some((hit, measures))
            })
    }

    pub(super) fn accepts_reading(
        &self,
        reading: &Candidate,
        counts: &[GraphBinding],
        measures: Option<&[GraphBinding]>,
        assignment: &GraphAssignment,
        pattern: &str,
        budget: &mut MatchBudget<'_>,
    ) -> Result<bool, MatchResourceError> {
        for (other_index, other) in self.accepted.iter().enumerate() {
            budget.interpretation(pattern, 1 + reading.slots.len(), 0)?;
            if other.candidate.position == reading.position
                && other.candidate.slots == reading.slots
                && other.counts == counts
                && self.measured.get(other_index).and_then(Option::as_deref) == measures
            {
                let comparisons = other.assignments.len().saturating_mul(
                    1 + assignment.nodes.len() + assignment.edges.len() + assignment.extra.len(),
                );
                budget.interpretation(pattern, comparisons, 0)?;
                return Ok(other.assignments.contains(assignment));
            }
        }
        Ok(false)
    }
}
