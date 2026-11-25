//! Dense, state-id-indexed view of an immutable NFA.

use super::predicate::{CompiledPositionAssertion, PredicateCatalog, PredicateId};
use super::spawn::{SpawnDecline, SpawnTable};
use crate::fsm::state_machine::StateMachineData;
use crate::fsm::types::TransitionLabel;
use crate::token_match::AttributeKey;
use compact_str::CompactString;

/// A definition's position in [`DenseMachine::pattern_name`]'s table.
///
/// The table is sorted by name, so index order is name order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PatternIndex(u32);

impl PatternIndex {
    pub(crate) fn new(index: usize) -> Self {
        Self(u32::try_from(index).expect("a catalog has fewer than 2^32 definitions"))
    }

    #[inline(always)]
    pub(crate) fn get(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone)]
pub(crate) struct DenseMachine {
    /// Contiguous CSR transition table indexed by
    /// `transition_base[state]..transition_base[state + 1]`.
    transitions: Vec<(TransitionLabel, usize)>,
    pattern_names: Box<[CompactString]>,
    final_pattern: Vec<Option<PatternIndex>>,
    /// Global id of a state's first transition, with a trailing sentinel equal
    /// to `transitions.len()`; `transition_base[state] + i` identifies
    /// transition `i` of `state` for per-sentence memo tables.
    pub(crate) transition_base: Vec<usize>,
    /// Distinct-predicate id per transition (indexed by global transition
    /// id). Pattern references duplicate identical attribute tests across
    /// many transitions; deduplicating them lets one memoized evaluation
    /// serve every transition sharing the predicate.
    pub(crate) predicate_id: Vec<PredicateId>,
    compiled_assertion: Vec<Option<CompiledPositionAssertion>>,
    /// Whether any transition asserts a *general* lookaround.
    ///
    /// Stored rather than scanned, because
    /// [`super::compiled::CompiledCatalog::requires_assertion_session`] reads it
    /// once per sentence at each of the matcher's entry points to decide whether
    /// to build an assertion session at all, and once more at compile time for
    /// the spawn-limit gate.
    has_lookaround_assertion: bool,
    pub(crate) spawn_table: SpawnTable,
}

impl DenseMachine {
    /// Builds the machine, indexing every final state's name together with
    /// `other_names`.
    pub(crate) fn build<'a>(
        machine: StateMachineData,
        other_names: impl IntoIterator<Item = &'a CompactString>,
        predicates: &mut PredicateCatalog,
    ) -> Self {
        let StateMachineData {
            transitions: state_transitions,
            final_pattern,
        } = machine;
        let pattern_names = final_pattern
            .iter()
            .flatten()
            .cloned()
            .chain(other_names.into_iter().cloned())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Box<[_]>>();
        let final_pattern = final_pattern
            .into_iter()
            .map(|name| {
                name.map(|name| {
                    PatternIndex::new(
                        pattern_names
                            .binary_search(&name)
                            .expect("every final name is indexed"),
                    )
                })
            })
            .collect();
        let state_count = state_transitions.len();

        let mut transition_base = Vec::with_capacity(state_count + 1);
        let mut total_transitions = 0usize;
        for outgoing in &state_transitions {
            transition_base.push(total_transitions);
            total_transitions += outgoing.len();
        }
        transition_base.push(total_transitions);

        let mut predicate_id = Vec::with_capacity(total_transitions);
        let mut compiled_assertion = Vec::with_capacity(total_transitions);
        for outgoing in &state_transitions {
            for (label, _) in outgoing {
                predicate_id.push(predicates.intern(label.attrs()));
                compiled_assertion.push(match label {
                    TransitionLabel::Assert(assertion) => {
                        Some(predicates.intern_position_assertion(assertion))
                    }
                    TransitionLabel::Epsilon | TransitionLabel::Consume(_) => None,
                });
            }
        }
        let spawn_table = SpawnTable::build(&state_transitions, predicates);
        let has_lookaround_assertion = compiled_assertion
            .iter()
            .flatten()
            .any(|assertion| matches!(assertion, CompiledPositionAssertion::Lookaround(_)));

        let mut transitions = Vec::with_capacity(total_transitions);
        for outgoing in state_transitions {
            transitions.extend(outgoing);
        }

        Self {
            transitions,
            pattern_names,
            final_pattern,
            transition_base,
            predicate_id,
            compiled_assertion,
            has_lookaround_assertion,
            spawn_table,
        }
    }

    /// Whether executing this machine ever consults a general lookaround.
    ///
    /// A `PreviousToken` assertion is excluded: the specialization evaluates
    /// it directly from the token slice without an assertion session.
    pub(crate) fn queries_lookaround(&self) -> bool {
        self.has_lookaround_assertion
    }

    pub(crate) fn required_attributes(&self) -> impl Iterator<Item = AttributeKey> + '_ {
        self.transitions
            .iter()
            .flat_map(|(label, _)| label.attrs().iter().map(|attribute| attribute.attr.clone()))
    }

    #[inline(always)]
    pub(crate) fn state_count(&self) -> usize {
        self.final_pattern.len()
    }

    pub(crate) fn spawn_decline(&self) -> Option<&SpawnDecline> {
        self.spawn_table.decline()
    }

    #[inline(always)]
    pub(crate) fn transitions(&self, state: usize) -> &[(TransitionLabel, usize)] {
        let Some(&start) = self.transition_base.get(state) else {
            return &[];
        };
        let Some(&end) = self.transition_base.get(state + 1) else {
            return &[];
        };
        &self.transitions[start..end]
    }

    #[inline(always)]
    pub(crate) fn final_pattern(&self, state: usize) -> Option<PatternIndex> {
        self.final_pattern.get(state).copied().flatten()
    }

    /// The number of indexed definitions; every [`PatternIndex`] is below it.
    pub(crate) fn pattern_count(&self) -> usize {
        self.pattern_names.len()
    }

    pub(crate) fn pattern_index(&self, name: &CompactString) -> Option<PatternIndex> {
        self.pattern_names
            .binary_search(name)
            .ok()
            .map(PatternIndex::new)
    }

    pub(crate) fn pattern_name(&self, pattern: PatternIndex) -> &CompactString {
        &self.pattern_names[pattern.get()]
    }

    pub(crate) fn assertion(
        &self,
        state: usize,
        transition_index: usize,
    ) -> &CompiledPositionAssertion {
        self.compiled_assertion[self.transition_base[state] + transition_index]
            .as_ref()
            .expect("assertion transition has a compiled assertion")
    }
}
