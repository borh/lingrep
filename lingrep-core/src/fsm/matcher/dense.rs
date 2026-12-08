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

const CLOSURE_FLAG_EXTERNAL: u32 = 1 << 31;
const CLOSURE_FALLBACK: u32 = u32::MAX;
const INLINE_NO_PATTERN: u32 = 0x7FFF_FFFF;
const INLINE_NO_STATE: u32 = u32::MAX;

/// Max states visited per state during compile-time pure-epsilon closure.
const MAX_PURE_CLOSURE_STATES: usize = 64;
/// Total entry cap across all expanded closures in a machine so pathological
/// epsilon cliques bound build time and memory.
const MAX_PURE_CLOSURE_TOTAL_ENTRIES: usize = 65_536;

/// Compact 8-byte per-state summary of the unconditional pure-epsilon closure.
///
/// - `tag & CLOSURE_FLAG_EXTERNAL == 0`: inline closure with zero guarded
///   assertion edges, at most one final pattern (`tag` or `INLINE_NO_PATTERN`),
///   and at most one consuming state (`payload` or `INLINE_NO_STATE`).
/// - `tag == CLOSURE_FALLBACK`: exceeded compile-time cap; fall back to BFS on
///   [`DenseMachine::epsilon_edges`].
/// - Otherwise: `tag & !CLOSURE_FLAG_EXTERNAL` indexes
///   `DenseMachine::expanded_closures`.
#[derive(Clone, Copy, Debug)]
struct StateClosureSummary {
    tag: u32,
    payload: u32,
}

impl StateClosureSummary {
    const fn inline(final_pattern: Option<PatternIndex>, consume_state: Option<u32>) -> Self {
        Self {
            tag: match final_pattern {
                Some(pattern) => pattern.0,
                None => INLINE_NO_PATTERN,
            },
            payload: match consume_state {
                Some(state) => state,
                None => INLINE_NO_STATE,
            },
        }
    }

    const fn external(index: u32) -> Self {
        Self {
            tag: CLOSURE_FLAG_EXTERNAL | index,
            payload: 0,
        }
    }

    const fn fallback() -> Self {
        Self {
            tag: CLOSURE_FALLBACK,
            payload: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ExpandedClosure {
    finals_start: u32,
    finals_end: u32,
    consumes_start: u32,
    consumes_end: u32,
    asserts_start: u32,
    asserts_end: u32,
}

/// Pre-computed unconditional pure-epsilon closure of one state.
pub(crate) enum ResolvedClosure<'a> {
    Inline {
        final_pattern: Option<PatternIndex>,
        consume_state: Option<u32>,
    },
    Expanded {
        finals: &'a [PatternIndex],
        consumes: &'a [u32],
        asserts: &'a [DenseEpsilonEdge],
    },
    Fallback,
}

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
    final_pattern: Box<[u32]>,
    closure_summary: Box<[StateClosureSummary]>,
    expanded_closures: Box<[ExpandedClosure]>,
    closure_finals: Box<[PatternIndex]>,
    closure_consumes: Box<[u32]>,
    closure_asserts: Box<[DenseEpsilonEdge]>,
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

        let (closure_summary, expanded_closures, closure_finals, closure_consumes, closure_asserts) =
            build_pure_closures(
                state_count,
                &consume_base,
                &epsilon_base,
                &epsilon_edges,
                &final_pattern,
            );

        Self {
            consume_edges: consume_edges.into_boxed_slice(),
            consume_base: consume_base.into_boxed_slice(),
            epsilon_edges: epsilon_edges.into_boxed_slice(),
            epsilon_base: epsilon_base.into_boxed_slice(),
            assertions: assertions.into_boxed_slice(),
            pattern_names,
            final_pattern,
            closure_summary,
            expanded_closures,
            closure_finals,
            closure_consumes,
            closure_asserts,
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

    #[inline(always)]
    pub(crate) fn resolve_closure(&self, state: usize) -> ResolvedClosure<'_> {
        let summary = self.closure_summary[state];
        if summary.tag & CLOSURE_FLAG_EXTERNAL == 0 {
            let final_pattern =
                (summary.tag != INLINE_NO_PATTERN).then_some(PatternIndex(summary.tag));
            let consume_state = (summary.payload != INLINE_NO_STATE).then_some(summary.payload);
            return ResolvedClosure::Inline {
                final_pattern,
                consume_state,
            };
        }
        if summary.tag == CLOSURE_FALLBACK {
            return ResolvedClosure::Fallback;
        }
        let expanded = self.expanded_closures[(summary.tag & !CLOSURE_FLAG_EXTERNAL) as usize];
        ResolvedClosure::Expanded {
            finals: &self.closure_finals
                [expanded.finals_start as usize..expanded.finals_end as usize],
            consumes: &self.closure_consumes
                [expanded.consumes_start as usize..expanded.consumes_end as usize],
            asserts: &self.closure_asserts
                [expanded.asserts_start as usize..expanded.asserts_end as usize],
        }
    }

    #[cfg(test)]
    pub(crate) fn force_closure_fallback_for_test(&mut self) {
        self.closure_summary.fill(StateClosureSummary::fallback());
    }
}

#[allow(clippy::type_complexity)]
fn build_pure_closures(
    state_count: usize,
    consume_base: &[u32],
    epsilon_base: &[u32],
    epsilon_edges: &[DenseEpsilonEdge],
    final_pattern: &[u32],
) -> (
    Box<[StateClosureSummary]>,
    Box<[ExpandedClosure]>,
    Box<[PatternIndex]>,
    Box<[u32]>,
    Box<[DenseEpsilonEdge]>,
) {
    let mut summaries = Vec::with_capacity(state_count);
    let mut expanded_closures = Vec::new();
    let mut closure_finals = Vec::new();
    let mut closure_consumes = Vec::new();
    let mut closure_asserts = Vec::new();

    let mut visited = vec![0u32; state_count];
    let mut generation = 0u32;
    let mut queue = Vec::with_capacity(MAX_PURE_CLOSURE_STATES);
    let mut finals = Vec::new();
    let mut consumes = Vec::new();
    let mut asserts = Vec::new();
    let mut total_entries = 0usize;

    for start in 0..state_count {
        generation = generation.wrapping_add(1);
        if generation == 0 {
            visited.fill(0);
            generation = 1;
        }
        queue.clear();
        finals.clear();
        consumes.clear();
        asserts.clear();

        visited[start] = generation;
        queue.push(u32::try_from(start).expect("NFA state id fits u32"));
        let mut cursor = 0usize;
        let mut overflowed = false;

        while cursor < queue.len() {
            let state_u32 = queue[cursor];
            let state = state_u32 as usize;
            cursor += 1;

            let pat = final_pattern[state];
            if pat != NO_PATTERN {
                finals.push(PatternIndex(pat));
            }
            if consume_base[state] != consume_base[state + 1] {
                consumes.push(state_u32);
            }
            let edge_start = epsilon_base[state] as usize;
            let edge_end = epsilon_base[state + 1] as usize;
            for &edge in &epsilon_edges[edge_start..edge_end] {
                if edge.assertion_index().is_some() {
                    asserts.push(edge);
                    continue;
                }
                let next = edge.next_state as usize;
                if visited[next] != generation {
                    if queue.len() >= MAX_PURE_CLOSURE_STATES {
                        overflowed = true;
                        break;
                    }
                    visited[next] = generation;
                    queue.push(edge.next_state);
                }
            }
            if overflowed {
                break;
            }
        }

        if overflowed {
            summaries.push(StateClosureSummary::fallback());
            continue;
        }

        finals.sort_unstable();
        finals.dedup();
        consumes.sort_unstable();
        consumes.dedup();
        asserts.sort_unstable_by_key(|edge| (edge.next_state, edge.assertion_index));
        asserts.dedup_by_key(|edge| (edge.next_state, edge.assertion_index));

        if asserts.is_empty()
            && finals.len() <= 1
            && consumes.len() <= 1
            && finals.first().is_none_or(|p| p.0 < INLINE_NO_PATTERN)
        {
            summaries.push(StateClosureSummary::inline(
                finals.first().copied(),
                consumes.first().copied(),
            ));
            continue;
        }

        let needed = finals.len() + consumes.len() + asserts.len();
        if total_entries + needed > MAX_PURE_CLOSURE_TOTAL_ENTRIES
            || expanded_closures.len() >= INLINE_NO_PATTERN as usize
        {
            summaries.push(StateClosureSummary::fallback());
            continue;
        }
        total_entries += needed;

        let finals_start = u32::try_from(closure_finals.len()).expect("closure finals fit in u32");
        closure_finals.extend_from_slice(&finals);
        let finals_end = u32::try_from(closure_finals.len()).expect("closure finals fit in u32");

        let consumes_start =
            u32::try_from(closure_consumes.len()).expect("closure consumes fit in u32");
        closure_consumes.extend_from_slice(&consumes);
        let consumes_end =
            u32::try_from(closure_consumes.len()).expect("closure consumes fit in u32");

        let asserts_start =
            u32::try_from(closure_asserts.len()).expect("closure asserts fit in u32");
        closure_asserts.extend_from_slice(&asserts);
        let asserts_end = u32::try_from(closure_asserts.len()).expect("closure asserts fit in u32");

        let index = u32::try_from(expanded_closures.len()).expect("expanded closures fit in u32");
        expanded_closures.push(ExpandedClosure {
            finals_start,
            finals_end,
            consumes_start,
            consumes_end,
            asserts_start,
            asserts_end,
        });
        summaries.push(StateClosureSummary::external(index));
    }

    (
        summaries.into_boxed_slice(),
        expanded_closures.into_boxed_slice(),
        closure_finals.into_boxed_slice(),
        closure_consumes.into_boxed_slice(),
        closure_asserts.into_boxed_slice(),
    )
}
