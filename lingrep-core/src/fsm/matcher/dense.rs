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
        let raw = u32::try_from(index).expect("a catalog has fewer than 2^32 definitions");
        assert!(raw != NO_PATTERN, "pattern index collides with sentinel");
        Self(raw)
    }

    #[inline(always)]
    pub(crate) fn get(self) -> usize {
        self.0 as usize
    }
}

const NO_PATTERN: u32 = u32::MAX;
const WILDCARD_PREDICATE: u32 = u32::MAX;
const NO_ASSERTION: u32 = u32::MAX;

/// Compact 8-byte consuming edge stored in [`DenseMachine::consume_edges`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct DenseConsumeEdge {
    pub(crate) next_state: u32,
    predicate_or_wildcard: u32,
}

impl DenseConsumeEdge {
    #[inline(always)]
    pub(crate) const fn predicate(self) -> Option<PredicateId> {
        if self.predicate_or_wildcard == WILDCARD_PREDICATE {
            None
        } else {
            Some(PredicateId::from_raw(self.predicate_or_wildcard))
        }
    }
}

/// Compact 8-byte epsilon/assertion edge stored in [`DenseMachine::epsilon_edges`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct DenseEpsilonEdge {
    pub(crate) next_state: u32,
    assertion_index: u32,
}

impl DenseEpsilonEdge {
    #[inline(always)]
    pub(crate) const fn assertion_index(self) -> Option<usize> {
        if self.assertion_index == NO_ASSERTION {
            None
        } else {
            Some(self.assertion_index as usize)
        }
    }
}

#[derive(Clone)]
pub(crate) struct DenseMachine {
    /// Contiguous CSR table of consuming edges, indexed by
    /// `consume_base[state]..consume_base[state + 1]`.
    consume_edges: Box<[DenseConsumeEdge]>,
    consume_base: Box<[u32]>,
    /// Contiguous CSR table of epsilon and position-assertion edges, indexed by
    /// `epsilon_base[state]..epsilon_base[state + 1]`.
    epsilon_edges: Box<[DenseEpsilonEdge]>,
    epsilon_base: Box<[u32]>,
    assertions: Box<[CompiledPositionAssertion]>,
    pattern_names: Box<[CompactString]>,
    /// Per-state final pattern index, or [`NO_PATTERN`] for non-final states.
    final_pattern: Box<[u32]>,
    /// Distinct attribute keys referenced by any consuming transition, collected
    /// once at build time so symbolic transition labels do not stay resident.
    required_attributes: Box<[AttributeKey]>,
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
                name.map_or(NO_PATTERN, |name| {
                    PatternIndex::new(
                        pattern_names
                            .binary_search(&name)
                            .expect("every final name is indexed"),
                    )
                    .0
                })
            })
            .collect::<Box<[_]>>();
        let state_count = state_transitions.len();

        let mut consume_base = Vec::with_capacity(state_count + 1);
        let mut consume_edges = Vec::new();
        let mut epsilon_base = Vec::with_capacity(state_count + 1);
        let mut epsilon_edges = Vec::new();
        let mut assertions = Vec::new();
        let mut required_set = std::collections::BTreeSet::new();

        for outgoing in &state_transitions {
            consume_base.push(
                u32::try_from(consume_edges.len()).expect("consume transition count fits u32"),
            );
            epsilon_base.push(
                u32::try_from(epsilon_edges.len()).expect("epsilon transition count fits u32"),
            );
            for (label, next_state) in outgoing {
                for attr in label.attrs() {
                    required_set.insert(attr.attr.clone());
                }
                let interned = predicates.intern(label.attrs());
                let next_state = u32::try_from(*next_state).expect("NFA state id fits u32");
                match label {
                    TransitionLabel::Consume(attrs) => {
                        let predicate_or_wildcard = if attrs.is_empty() {
                            WILDCARD_PREDICATE
                        } else {
                            let raw = interned.raw();
                            assert!(
                                raw != WILDCARD_PREDICATE,
                                "predicate id collides with wildcard sentinel"
                            );
                            raw
                        };
                        consume_edges.push(DenseConsumeEdge {
                            next_state,
                            predicate_or_wildcard,
                        });
                    }
                    TransitionLabel::Epsilon => {
                        epsilon_edges.push(DenseEpsilonEdge {
                            next_state,
                            assertion_index: NO_ASSERTION,
                        });
                    }
                    TransitionLabel::Assert(assertion) => {
                        let compiled = predicates.intern_position_assertion(assertion);
                        let assertion_index = u32::try_from(assertions.len())
                            .expect("assertion transition count fits u32");
                        assert!(
                            assertion_index != NO_ASSERTION,
                            "assertion index collides with sentinel"
                        );
                        assertions.push(compiled);
                        epsilon_edges.push(DenseEpsilonEdge {
                            next_state,
                            assertion_index,
                        });
                    }
                }
            }
        }
        consume_base
            .push(u32::try_from(consume_edges.len()).expect("consume transition count fits u32"));
        epsilon_base
            .push(u32::try_from(epsilon_edges.len()).expect("epsilon transition count fits u32"));

        let spawn_table = SpawnTable::build(&state_transitions, predicates);
        let has_lookaround_assertion = assertions
            .iter()
            .any(|assertion| matches!(assertion, CompiledPositionAssertion::Lookaround(_)));
        let required_attributes = required_set.into_iter().collect::<Box<[_]>>();

        Self {
            consume_edges: consume_edges.into_boxed_slice(),
            consume_base: consume_base.into_boxed_slice(),
            epsilon_edges: epsilon_edges.into_boxed_slice(),
            epsilon_base: epsilon_base.into_boxed_slice(),
            assertions: assertions.into_boxed_slice(),
            pattern_names,
            final_pattern,
            required_attributes,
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
        self.required_attributes.iter().cloned()
    }

    #[inline(always)]
    pub(crate) fn state_count(&self) -> usize {
        self.final_pattern.len()
    }

    pub(crate) fn spawn_decline(&self) -> Option<&SpawnDecline> {
        self.spawn_table.decline()
    }

    #[inline(always)]
    pub(crate) fn consume_edges(&self, state: usize) -> &[DenseConsumeEdge] {
        let start = self.consume_base[state] as usize;
        let end = self.consume_base[state + 1] as usize;
        &self.consume_edges[start..end]
    }

    #[inline(always)]
    pub(crate) fn has_consume_edges(&self, state: usize) -> bool {
        self.consume_base[state] != self.consume_base[state + 1]
    }

    #[inline(always)]
    pub(crate) fn epsilon_edges(&self, state: usize) -> &[DenseEpsilonEdge] {
        let start = self.epsilon_base[state] as usize;
        let end = self.epsilon_base[state + 1] as usize;
        &self.epsilon_edges[start..end]
    }

    #[inline(always)]
    pub(crate) fn final_pattern(&self, state: usize) -> Option<PatternIndex> {
        let raw = *self.final_pattern.get(state)?;
        (raw != NO_PATTERN).then_some(PatternIndex(raw))
    }

    /// Upper bound of the valid range of [`PatternIndex`] values, exclusive.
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

    #[inline(always)]
    pub(crate) fn assertion_by_index(&self, index: usize) -> &CompiledPositionAssertion {
        &self.assertions[index]
    }
}
