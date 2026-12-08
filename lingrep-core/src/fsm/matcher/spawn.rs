//! Compile-time spawn table and its per-position injection routine.
//!
//! See [`SpawnTable`] for the closure-prefiltering rationale and
//! [`inject_active_spawns`] for how the executor uses it at each token position.

use super::exec::{ActiveState, ExecScratch};
use super::predicate::{
    CompiledPositionAssertion, PredicateCatalog, PredicateId, PredicateSession,
    SpawnPredicateDescriptor,
};
#[cfg(feature = "bench-instrumentation")]
use super::spawn_candidate_metrics::{
    SpawnCandidateCatalogMetrics, SpawnPredicateShapeMetric, SpawnSafeAtomMetric,
};
use super::spawn_dispatch::SpawnDispatch;
use crate::fsm::types::*;
use crate::token_match::{SequenceToken, TokenSequence};
use std::collections::HashMap;
#[cfg(feature = "bench-instrumentation")]
use std::collections::{BTreeMap, BTreeSet};

/// Compile-time image of the state-0 epsilon/assertion closure.
///
/// The executor injects a fresh match attempt at every token position. Doing
/// that by re-walking the epsilon closure of state 0 made injection cost
/// O(closure size) per position, with most injected states failing their first
/// predicate. This table computes that closure once: per position the
/// executor evaluates the (deduplicated) assertion conditions and each entry
/// state's consuming predicates, and materializes only the entry states that
/// can actually make progress. States on the closure with no consuming
/// transition are never materialized; they cannot affect any observable
/// output (they emit nothing and produce no successors).
#[derive(Clone, Default)]
pub(crate) enum SpawnTable {
    /// No consuming entry states are reachable from state 0 (e.g. an empty
    /// machine or a catalog whose definitions are all tree-evaluated).
    #[default]
    Empty,
    /// Built closure prefilter with at least one consuming entry state.
    Active(ActiveSpawnTable),
    /// Construction exceeded its bounds. The executor then uses per-position
    /// epsilon closure, preserving matching semantics at higher cost; the
    /// fallback is logged when the table is built.
    Declined(SpawnDecline),
}

#[derive(Clone)]
pub(crate) struct ActiveSpawnTable {
    /// Deduplicated assertions guarding pre-consume paths (`^`,
    /// `preceded_by(...)`); indexes are bit positions in a `u64` mask.
    conditions: Vec<CompiledPositionAssertion>,
    /// Closure states owning at least one consuming transition, in
    /// deterministic (state id) order.
    entries: Vec<SpawnEntry>,
    /// Consuming entry states grouped by their deduplicated token predicate.
    /// One evaluation can therefore admit every condition-ready entry that
    /// shares the predicate.
    predicate_groups: Vec<SpawnPredicateGroup>,
    predicate_entry_indexes: Vec<usize>,
    /// Direct `(entry, from_state, next_state)` consuming edges per group,
    /// allowing spawn admission to emit directly into `next_states` without
    /// re-evaluating the group's predicate in the main frontier loop.
    predicate_direct_edges: Vec<SpawnDirectEdge>,
    #[cfg(feature = "bench-instrumentation")]
    shape_count: usize,
    #[cfg(test)]
    referenced_conditions: u64,
    /// Only constant-time position predicates can be evaluated eagerly.
    eager_conditions: u64,
    /// Compile-time candidate index. `None` for a table with fewer than two
    /// groups, which uses the per-group scan.
    dispatch: Option<SpawnDispatch>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SpawnDecline {
    pub(crate) budget: &'static str,
    pub(crate) requested: usize,
    pub(crate) maximum: usize,
}

#[derive(Clone)]
struct SpawnEntry {
    #[cfg(test)]
    state: usize,
    /// Alternative condition sets as bitmasks over `conditions`; the entry
    /// is reachable at a position when any alternative's conditions all
    /// hold. An empty mask means an unconditional epsilon path exists.
    condition_alts: Vec<u64>,
}

struct SpawnBuildEntry {
    state: usize,
    condition_alts: Vec<u64>,
    consume_transitions: Vec<usize>,
}

#[derive(Clone, Copy)]
struct SpawnDirectEdge {
    entry: u32,
    from_state: u32,
    next_state: u32,
}

#[derive(Clone)]
struct SpawnPredicateGroup {
    predicate: PredicateId,
    entry_start: usize,
    entry_end: usize,
    edge_start: usize,
    edge_end: usize,
    /// True when a `SpawnDispatch` bitset hit alone proves `predicate` holds.
    proved_by_dispatch: bool,
    /// True when every entry in this group has unconditional reachability (`[0]`).
    all_unconditional: bool,
    /// Finite-positive classification of `predicate`, which the compile-time
    /// dispatcher indexes and the gated census reports.
    descriptor: SpawnPredicateDescriptor,
    #[cfg(feature = "bench-instrumentation")]
    shape_id: usize,
}

/// Bit width of a condition-set mask; more distinct pre-consume assertions
/// than this forces the fallback.
const MAX_SPAWN_CONDITIONS: usize = u64::BITS as usize;
/// Bound on explored (state, condition-set) pairs during table construction.
const MAX_SPAWN_SETS: usize = 4096;

impl SpawnTable {
    /// A declined table uses per-position epsilon closure. Differential tests
    /// treat that path as the reference semantics.
    fn declined(decline: SpawnDecline) -> Self {
        Self::Declined(decline)
    }

    pub(crate) fn decline(&self) -> Option<&SpawnDecline> {
        match self {
            Self::Declined(decline) => Some(decline),
            Self::Empty | Self::Active(_) => None,
        }
    }

    pub(crate) fn bind_attributes(&mut self, projection: &crate::token_match::BoundProjection) {
        if let Self::Active(table) = self
            && let Some(dispatch) = &mut table.dispatch
        {
            dispatch.bind_attributes(projection);
        }
    }

    pub(crate) fn build(
        transitions: &[Vec<(TransitionLabel, usize)>],
        predicates: &mut PredicateCatalog,
    ) -> Self {
        let fallback = |decline| {
            log::debug!(
                "spawn table construction declined; matcher falls back to \
                 per-position closure injection"
            );
            Self::declined(decline)
        };
        if transitions.is_empty() {
            return Self::Empty;
        }

        let mut conditions: Vec<CompiledPositionAssertion> = Vec::new();
        // Antichain of minimal condition masks per reached state.
        let mut reached: HashMap<usize, Vec<u64>> = HashMap::new();
        let mut work: Vec<(usize, u64)> = vec![(0, 0)];
        let mut explored_sets = 0usize;

        while let Some((state, mask)) = work.pop() {
            let alts = reached.entry(state).or_default();
            if alts.iter().any(|&known| known & !mask == 0) {
                // A subset of these conditions already reaches this state.
                continue;
            }
            alts.retain(|&known| mask & !known != 0);
            alts.push(mask);
            explored_sets += 1;
            if explored_sets > MAX_SPAWN_SETS {
                return fallback(SpawnDecline {
                    budget: "spawn condition sets",
                    requested: explored_sets,
                    maximum: MAX_SPAWN_SETS,
                });
            }
            for (label, next) in transitions.get(state).map_or(&[][..], Vec::as_slice) {
                match label {
                    TransitionLabel::Consume(_) => {}
                    TransitionLabel::Epsilon => work.push((*next, mask)),
                    TransitionLabel::Assert(assertion) => {
                        let assertion = predicates.intern_position_assertion(assertion);
                        let id = conditions
                            .iter()
                            .position(|known| known == &assertion)
                            .unwrap_or_else(|| {
                                conditions.push(assertion);
                                conditions.len() - 1
                            });
                        if id >= MAX_SPAWN_CONDITIONS {
                            return fallback(SpawnDecline {
                                budget: "spawn conditions",
                                requested: id + 1,
                                maximum: MAX_SPAWN_CONDITIONS,
                            });
                        }
                        work.push((*next, mask | (1 << id)));
                    }
                }
            }
        }

        let mut build_entries: Vec<SpawnBuildEntry> = reached
            .into_iter()
            .filter_map(|(state, condition_alts)| {
                let consume_transitions: Vec<usize> = transitions
                    .get(state)
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .enumerate()
                    .filter(|(_, (label, _))| matches!(label, TransitionLabel::Consume(_)))
                    .map(|(index, _)| index)
                    .collect();
                (!consume_transitions.is_empty()).then_some(SpawnBuildEntry {
                    state,
                    condition_alts,
                    consume_transitions,
                })
            })
            .collect();
        build_entries.sort_by_key(|entry| entry.state);
        if build_entries.is_empty() {
            return Self::Empty;
        }
        let mut grouped_entries: Vec<(PredicateId, Vec<usize>, Vec<SpawnDirectEdge>)> = Vec::new();
        for (entry_index, entry) in build_entries.iter().enumerate() {
            let entry_u32 = u32::try_from(entry_index).expect("spawn entry index fits in u32");
            let from_state = u32::try_from(entry.state).expect("spawn state id fits in u32");
            for &transition_index in &entry.consume_transitions {
                let (label, next_state) = &transitions[entry.state][transition_index];
                let predicate = predicates.intern(label.attrs());
                let group_index = grouped_entries
                    .iter()
                    .position(|(known, _, _)| *known == predicate)
                    .unwrap_or_else(|| {
                        grouped_entries.push((predicate, Vec::new(), Vec::new()));
                        grouped_entries.len() - 1
                    });
                let (_, entries, edges) = &mut grouped_entries[group_index];
                if entries.last() != Some(&entry_index) {
                    entries.push(entry_index);
                }
                edges.push(SpawnDirectEdge {
                    entry: entry_u32,
                    from_state,
                    next_state: u32::try_from(*next_state)
                        .expect("spawn target state id fits in u32"),
                });
            }
        }
        let mut predicate_entry_indexes = Vec::new();
        let mut predicate_direct_edges = Vec::new();
        let predicate_groups = grouped_entries
            .into_iter()
            .map(|(predicate, entries, edges)| {
                let all_unconditional = entries
                    .iter()
                    .all(|&entry| build_entries[entry].condition_alts.as_slice() == [0]);
                let entry_start = predicate_entry_indexes.len();
                predicate_entry_indexes.extend(entries);
                let edge_start = predicate_direct_edges.len();
                predicate_direct_edges.extend(edges);
                SpawnPredicateGroup {
                    predicate,
                    entry_start,
                    entry_end: predicate_entry_indexes.len(),
                    edge_start,
                    edge_end: predicate_direct_edges.len(),
                    proved_by_dispatch: predicates.is_proved_by_dispatch(predicate),
                    all_unconditional,
                    descriptor: predicates.spawn_candidate_descriptor(predicate),
                    #[cfg(feature = "bench-instrumentation")]
                    shape_id: 0,
                }
            })
            .collect::<Vec<_>>();
        #[cfg(feature = "bench-instrumentation")]
        let (predicate_groups, shape_count) = {
            let mut predicate_groups = predicate_groups;
            let shape_ids = predicate_groups
                .iter()
                .map(|group| group.descriptor.shape_signature.clone())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .enumerate()
                .map(|(id, signature)| (signature, id))
                .collect::<BTreeMap<_, _>>();
            for group in &mut predicate_groups {
                group.shape_id = shape_ids[&group.descriptor.shape_signature];
            }
            (predicate_groups, shape_ids.len())
        };
        let entries = build_entries
            .into_iter()
            .map(|entry| SpawnEntry {
                #[cfg(test)]
                state: entry.state,
                condition_alts: entry.condition_alts,
            })
            .collect::<Vec<_>>();
        let referenced_conditions = entries
            .iter()
            .flat_map(|entry| entry.condition_alts.iter())
            .fold(0u64, |union, &alternative| union | alternative);
        let eager_conditions =
            conditions
                .iter()
                .enumerate()
                .fold(0u64, |mask, (bit, condition)| {
                    let bit_mask = 1u64 << bit;
                    if referenced_conditions & bit_mask != 0
                        && !matches!(condition, CompiledPositionAssertion::Lookaround(_))
                    {
                        mask | bit_mask
                    } else {
                        mask
                    }
                });

        let dispatch = SpawnDispatch::build(
            &predicate_groups
                .iter()
                .map(|group| group.descriptor.clone())
                .collect::<Vec<_>>(),
        );

        Self::Active(ActiveSpawnTable {
            conditions,
            entries,
            predicate_groups,
            predicate_entry_indexes,
            predicate_direct_edges,
            #[cfg(feature = "bench-instrumentation")]
            shape_count,
            #[cfg(test)]
            referenced_conditions,
            eager_conditions,
            dispatch,
        })
    }

    #[cfg(feature = "bench-instrumentation")]
    pub(crate) fn spawn_candidate_catalog_metrics(&self) -> SpawnCandidateCatalogMetrics {
        let Self::Active(table) = self else {
            return SpawnCandidateCatalogMetrics::default();
        };
        let mut metrics = SpawnCandidateCatalogMetrics {
            spawn_groups: table.predicate_groups.len(),
            ..SpawnCandidateCatalogMetrics::default()
        };
        let mut scheme_a_attributes = BTreeSet::new();
        let mut scheme_b_attributes = BTreeSet::new();
        let mut safe_atoms = BTreeMap::new();
        let mut shapes = BTreeMap::new();
        for group in &table.predicate_groups {
            match group.descriptor.finite_atoms.len() {
                0 => metrics.zero_safe_groups += 1,
                1 => metrics.one_safe_groups += 1,
                _ => metrics.multiple_safe_groups += 1,
            }
            if let Some(atom) = &group.descriptor.scheme_a {
                scheme_a_attributes.insert(atom.attribute.key().clone());
            } else {
                metrics.scheme_a_undiscriminated_groups += 1;
            }
            if group.descriptor.finite_atoms.is_empty() {
                metrics.scheme_b_undiscriminated_groups += 1;
            }
            for atom in &group.descriptor.finite_atoms {
                scheme_b_attributes.insert(atom.attribute.key().clone());
                *safe_atoms
                    .entry((atom.attribute.key().clone(), atom.operator))
                    .or_insert(0) += 1;
            }
            let shape = shapes
                .entry(group.shape_id)
                .or_insert_with(|| (group.descriptor.shape_signature.clone(), 0));
            shape.1 += 1;
        }
        metrics.scheme_a_indexed_attributes = scheme_a_attributes.len();
        metrics.scheme_b_indexed_attributes = scheme_b_attributes.len();
        metrics.safe_atoms = safe_atoms
            .into_iter()
            .map(|((attribute, operator), atoms)| SpawnSafeAtomMetric {
                attribute,
                operator,
                atoms,
            })
            .collect();
        metrics.shapes = shapes
            .into_iter()
            .map(|(id, (signature, groups))| SpawnPredicateShapeMetric {
                id,
                signature,
                groups,
            })
            .collect();
        metrics
    }

    #[cfg(feature = "bench-instrumentation")]
    pub(crate) fn spawn_candidate_dimensions(&self) -> (usize, usize) {
        match self {
            Self::Active(table) => (table.predicate_groups.len(), table.shape_count),
            Self::Empty | Self::Declined(_) => (0, 0),
        }
    }

    /// Each group's predicate and its finite-positive classification, in
    /// table order.
    #[cfg(test)]
    pub(crate) fn groups_for_test(&self) -> Vec<(PredicateId, SpawnPredicateDescriptor)> {
        match self {
            Self::Active(table) => table
                .predicate_groups
                .iter()
                .map(|group| (group.predicate, group.descriptor.clone()))
                .collect(),
            Self::Empty | Self::Declined(_) => Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn dispatch_for_test(&self) -> Option<&SpawnDispatch> {
        match self {
            Self::Active(table) => table.dispatch.as_ref(),
            Self::Empty | Self::Declined(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn clear_dispatch_for_test(&mut self) {
        if let Self::Active(table) = self {
            table.dispatch = None;
        }
    }

    #[cfg(test)]
    fn is_declined(&self) -> bool {
        matches!(self, Self::Declined(_))
    }

    #[cfg(test)]
    fn active_for_test(&self) -> Option<&ActiveSpawnTable> {
        match self {
            Self::Active(table) => Some(table),
            Self::Empty | Self::Declined(_) => None,
        }
    }
}

struct ConditionState {
    evaluated: u64,
    holds: u64,
}

impl ConditionState {
    #[inline(always)]
    fn failed(&self) -> u64 {
        self.evaluated & !self.holds
    }

    #[inline(always)]
    fn entry_holds<F>(
        &mut self,
        table: &ActiveSpawnTable,
        entry: &SpawnEntry,
        index: usize,
        assertion_holds: &mut F,
    ) -> bool
    where
        F: FnMut(&CompiledPositionAssertion, usize) -> bool,
    {
        for &alternative in &entry.condition_alts {
            if alternative & self.failed() != 0 {
                continue;
            }
            let mut pending = alternative & !self.evaluated;
            let mut ok = true;
            while pending != 0 {
                let bit = pending.trailing_zeros() as usize;
                let bit_mask = 1u64 << bit;
                pending &= pending - 1;
                self.evaluated |= bit_mask;
                if assertion_holds(&table.conditions[bit], index) {
                    self.holds |= bit_mask;
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                return true;
            }
        }
        false
    }
}

/// Shared by the dispatched and undispatched paths so the two cannot drift.
///
/// `inline(always)` rather than `inline`: extracting this body from
/// `inject_active_spawns` regressed the one-group path despite identical work;
/// only code layout changed. Sharing one body prevents path drift, and forcing
/// the inline keeps the shared helper out of the hot call path.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn inject_group<const DISPATCHED: bool, S: TokenSequence + ?Sized, F, T>(
    table: &ActiveSpawnTable,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    index: usize,
    next_states: &mut Vec<ActiveState>,
    conditions: &mut ConditionState,
    assertion_holds: &mut F,
    on_transition: &mut T,
    start_token: u32,
    group: &SpawnPredicateGroup,
) where
    F: FnMut(&CompiledPositionAssertion, usize) -> bool,
    T: FnMut(usize, usize, usize),
{
    if !group.all_unconditional {
        let failed = conditions.failed();
        if failed != 0 {
            let group_entries = &table.predicate_entry_indexes[group.entry_start..group.entry_end];
            if !group_entries.iter().any(|&entry| {
                table.entries[entry]
                    .condition_alts
                    .iter()
                    .any(|&alternative| alternative & failed == 0)
            }) {
                return;
            }
        }
    }
    #[cfg(feature = "bench-instrumentation")]
    {
        let token =
            SequenceToken::new(tokens, index).expect("spawn index is inside the token sequence");
        predicates.record_spawn_candidate(&group.descriptor, group.shape_id, &token);
    }
    let matched = (DISPATCHED && group.proved_by_dispatch)
        || predicates.matches_at_spawn(group.predicate, tokens, index);
    if !matched {
        return;
    }
    let direct_edges = &table.predicate_direct_edges[group.edge_start..group.edge_end];
    if group.all_unconditional {
        for edge in direct_edges {
            on_transition(edge.from_state as usize, index, edge.next_state as usize);
            next_states.push(ActiveState {
                state: edge.next_state,
                start_token,
            });
        }
        return;
    }
    let mut last_entry = u32::MAX;
    let mut last_holds = false;
    for edge in direct_edges {
        if edge.entry != last_entry {
            last_entry = edge.entry;
            let entry = &table.entries[edge.entry as usize];
            last_holds = conditions.entry_holds(table, entry, index, assertion_holds);
        }
        if last_holds {
            on_transition(edge.from_state as usize, index, edge.next_state as usize);
            next_states.push(ActiveState {
                state: edge.next_state,
                start_token,
            });
        }
    }
}

/// Emit the post-consume successors of match attempts starting at `index`
/// directly into `next_states`.
///
/// Semantically this is the epsilon closure of state 0 validated at `index`
/// followed by one consuming step on `tokens[index]`. Grouping entry states by
/// their deduplicated token predicate lets each group check its predicate at
/// most once (and zero times when `SpawnDispatch` already proved a single
/// finite-positive atom), then emit its consuming targets straight into
/// `next_states` without re-checking the predicate in the main frontier loop.
#[allow(clippy::too_many_arguments)]
pub(crate) fn inject_active_spawns<S: TokenSequence + ?Sized, F, T>(
    table: &ActiveSpawnTable,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    index: usize,
    next_states: &mut Vec<ActiveState>,
    scratch: &mut ExecScratch,
    assertion_holds: &mut F,
    on_transition: &mut T,
) where
    F: FnMut(&CompiledPositionAssertion, usize) -> bool,
    T: FnMut(usize, usize, usize),
{
    let start_token = u32::try_from(index).expect("sentence token count fits u32");
    #[cfg(feature = "bench-instrumentation")]
    predicates.begin_spawn_position();
    let mut holds = 0u64;
    let mut eager = table.eager_conditions;
    while eager != 0 {
        let bit = eager.trailing_zeros() as usize;
        eager &= eager - 1;
        if assertion_holds(&table.conditions[bit], index) {
            holds |= 1u64 << bit;
        }
    }
    let mut conditions = ConditionState {
        evaluated: table.eager_conditions,
        holds,
    };

    // The census measures the pre-dispatch call population; see
    // `PredicateSession::measuring_spawn_candidates`.
    #[cfg(feature = "bench-instrumentation")]
    let dispatch = table
        .dispatch
        .as_ref()
        .filter(|_| !predicates.measuring_spawn_candidates());
    #[cfg(not(feature = "bench-instrumentation"))]
    let dispatch = table.dispatch.as_ref();

    match dispatch {
        // No index: every group is a candidate, exactly as before.
        None => {
            for group in &table.predicate_groups {
                inject_group::<false, _, _, _>(
                    table,
                    predicates,
                    tokens,
                    index,
                    next_states,
                    &mut conditions,
                    assertion_holds,
                    on_transition,
                    start_token,
                    group,
                );
            }
        }
        // Indexed: consider only the groups whose canonical finite-positive
        // atom accepts this token. Ascending bit order is the table's own
        // group order, so `next_states` sees the identical insertion sequence.
        Some(dispatch) => {
            let words = dispatch.words();
            let candidates = scratch.spawn_candidates(words);
            let token = SequenceToken::new(tokens, index)
                .expect("spawn index is inside the token sequence");
            dispatch.candidates(&token, candidates);
            for (word, mut bits) in candidates.iter().copied().enumerate() {
                while bits != 0 {
                    let group = word * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    inject_group::<true, _, _, _>(
                        table,
                        predicates,
                        tokens,
                        index,
                        next_states,
                        &mut conditions,
                        assertion_holds,
                        on_transition,
                        start_token,
                        &table.predicate_groups[group],
                    );
                }
            }
        }
    }
    #[cfg(feature = "bench-instrumentation")]
    predicates.finish_spawn_position();
}

#[cfg(test)]
mod spawn_table_tests {
    use super::{CompiledPositionAssertion, SpawnDecline, SpawnTable};
    use crate::fsm::matcher::dense::DenseMachine;
    use crate::fsm::matcher::exec;
    use crate::fsm::matcher::predicate::{PredicateCatalog, PredicateSession};
    use crate::fsm::types::{PositionAssertion, TransitionLabel};
    use crate::fsm::{CompileLimits, PatternSource, compile_catalog};
    use crate::token_match::{TokenAttributeIndex, TokenInfo};
    use std::collections::HashMap;

    /// Differential patterns: anchors, previous-token assertions, nullable
    /// prefixes, quantifiers, alternation, set membership, and regex — the
    /// constructs whose spawn behavior the table has to reproduce.
    const DIFFERENTIAL_PATTERN: &str = "\
fragment ARU := [text in {ある, 有る}].
anchored := ^ [unidic.pos1=NOUN] [unidic.pos1=VERB]? $.
prev := preceded_by([unidic.pos1=ADV]) [unidic.pos1=NOUN].
sou := [text=そう] @ARU.
run := [unidic.pos1=NOUN]+ [unidic.pos1=VERB].
alt := ([text=a] | [text=b]) [text=c]+.
zero := [unidic.pos1=ADJ]? [unidic.pos1=NOUN] [unidic.pos1=VERB].
notin := [text not in {x, y}] [text=z].
re := [text~/^a+b$/] [text=c].
tail := [unidic.pos1=VERB] $.
";

    fn dense_for(source: &str) -> (DenseMachine, PredicateCatalog) {
        let compiled = compile_catalog(
            PatternSource::named("spawn-table.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        assert!(
            compiled.diagnostics.is_empty(),
            "{:?}",
            compiled.diagnostics
        );
        (
            compiled.matcher.dense_for_test().clone(),
            compiled.matcher.predicates_for_test().clone(),
        )
    }

    fn derived_unconditional_group_count(table: &SpawnTable) -> usize {
        let Some(table) = table.active_for_test() else {
            return 0;
        };
        table
            .predicate_groups
            .iter()
            .filter(|group| {
                table.predicate_entry_indexes[group.entry_start..group.entry_end]
                    .iter()
                    .all(|&entry| table.entries[entry].condition_alts.as_slice() == [0])
            })
            .count()
    }

    #[test]
    fn tracked_catalog_spawn_group_classification() {
        let mut classification = Vec::new();
        #[cfg(feature = "bench-instrumentation")]
        let mut candidates = Vec::new();
        for (name, source) in crate::testing::catalogs::tracked_catalog_sources()
            .into_iter()
            .filter(|(name, _)| name.starts_with("patterns/"))
        {
            let (dense, _) = dense_for(&source);
            let table = &dense.spawn_table;
            assert!(!table.is_declined(), "{name} spawn table declined");
            let (conditions, groups, unconditional) = match table {
                SpawnTable::Active(active) => (
                    active.referenced_conditions,
                    active.predicate_groups.len(),
                    derived_unconditional_group_count(table),
                ),
                SpawnTable::Empty | SpawnTable::Declined(_) => (0, 0, 0),
            };
            classification.push(format!(
                "{name}: ({conditions:#x}, {groups}, {unconditional})"
            ));
            #[cfg(feature = "bench-instrumentation")]
            {
                let metrics = table.spawn_candidate_catalog_metrics();
                candidates.push(format!(
                    "{name}: {:?}",
                    (
                        metrics.spawn_groups,
                        metrics.zero_safe_groups,
                        metrics.one_safe_groups,
                        metrics.multiple_safe_groups,
                        metrics.scheme_a_indexed_attributes,
                        metrics.scheme_b_indexed_attributes,
                    )
                ));
                assert_eq!(
                    metrics.scheme_a_undiscriminated_groups, metrics.zero_safe_groups,
                    "{name} Scheme A"
                );
                assert_eq!(
                    metrics.scheme_b_undiscriminated_groups, metrics.zero_safe_groups,
                    "{name} Scheme B"
                );
                assert_eq!(
                    metrics
                        .shapes
                        .iter()
                        .map(|shape| shape.groups)
                        .sum::<usize>(),
                    metrics.spawn_groups,
                    "{name} shape total"
                );
                assert_eq!(
                    metrics
                        .shapes
                        .iter()
                        .map(|shape| shape.id)
                        .collect::<Vec<_>>(),
                    (0..metrics.shapes.len()).collect::<Vec<_>>(),
                    "{name} dense shape ids"
                );
            }
        }
        insta::with_settings!({description => crate::testing::catalogs::CATALOG_PIN_HINT}, {
            insta::assert_snapshot!(classification.join("\n"));
            #[cfg(feature = "bench-instrumentation")]
            insta::assert_snapshot!("tracked_catalog_spawn_candidates", candidates.join("\n"));
        });
    }

    fn with_forced_fallback(dense: &DenseMachine) -> DenseMachine {
        let mut fallback = dense.clone();
        fallback.spawn_table = SpawnTable::declined(SpawnDecline {
            budget: "test",
            requested: 1,
            maximum: 0,
        });
        fallback
    }

    fn token(orth: &str, pos1: &str) -> TokenInfo {
        let mut token = TokenInfo::default();
        token.set(TokenAttributeIndex::Orth, orth.into());
        token.set(TokenAttributeIndex::Pos1, pos1.into());
        token
    }

    fn mixed_catalog_pattern(assertion_definitions: usize) -> String {
        let mut source = String::from("pattern plain := [text=token].\n");
        for index in 0..assertion_definitions {
            source.push_str(&format!(
                "pattern probe{index} := preceded_by([text=prev{index}]) [text=token].\n"
            ));
        }
        source
    }

    fn sequential_assertion_antichain_pattern(levels: usize) -> String {
        let mut source = String::from("pattern antichain := ");
        for level in 0..levels {
            source.push_str(&format!(
                "(preceded_by([text=left{level}]) | preceded_by([text=right{level}])) "
            ));
        }
        source.push_str("[text=token].\n");
        source
    }

    /// The spawn table must be observationally identical to per-position
    /// epsilon-closure injection on
    /// every stream, complete `Match` values included.
    #[test]
    fn spawn_table_is_equivalent_to_closure_injection() {
        let (dense, predicates) = dense_for(DIFFERENTIAL_PATTERN);
        let active = dense
            .spawn_table
            .active_for_test()
            .expect("differential pattern builds an active spawn table");
        let unconditional = derived_unconditional_group_count(&dense.spawn_table);
        assert!(unconditional > 0, "fixture needs an unconditional group");
        assert!(
            unconditional < active.predicate_groups.len(),
            "fixture needs a conditional group"
        );
        let fallback = with_forced_fallback(&dense);

        let orths = ["a", "b", "c", "z", "x", "ab", "aab", "そう", "ある", "y"];
        let tags = ["NOUN", "VERB", "ADV", "ADJ", "PART"];
        let mut seed = 0x9e37_79b9_u64;
        let mut random = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };

        let mut total_matches = 0usize;
        for _ in 0..400 {
            let len = random() % 17;
            let tokens: Vec<TokenInfo> = (0..len)
                .map(|_| token(orths[random() % orths.len()], tags[random() % tags.len()]))
                .collect();
            let expected_session = PredicateSession::new_unmemoized(&predicates);
            let expected = exec::find_matches_dense(&fallback, &expected_session, &tokens);
            drop(expected_session);
            let actual_session = PredicateSession::new_unmemoized(&predicates);
            let actual = exec::find_matches_dense(&dense, &actual_session, &tokens);
            assert_eq!(actual, expected, "tokens: {tokens:?}");
            total_matches += actual.len();
        }
        assert!(total_matches > 100, "vacuous differential: {total_matches}");
    }

    #[test]
    fn spawn_table_matches_fallback_transition_multiset() {
        let (dense, predicates) = dense_for(DIFFERENTIAL_PATTERN);
        let fallback = with_forced_fallback(&dense);

        let orths = ["a", "b", "c", "z", "そう", "ある"];
        let tags = ["NOUN", "VERB", "ADV", "ADJ"];
        let mut seed = 0x51ed_2701_u64;
        let mut random = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };

        let mut total_entries = 0usize;
        for _ in 0..100 {
            let len = random() % 12;
            let tokens: Vec<TokenInfo> = (0..len)
                .map(|_| token(orths[random() % orths.len()], tags[random() % tags.len()]))
                .collect();
            let expected_session = PredicateSession::new_unmemoized(&predicates);
            let (expected_matches, mut expected) =
                exec::find_matches_with_transitions_dense(&fallback, &expected_session, &tokens);
            drop(expected_session);
            let actual_session = PredicateSession::new_unmemoized(&predicates);
            let (actual_matches, mut actual) =
                exec::find_matches_with_transitions_dense(&dense, &actual_session, &tokens);
            assert_eq!(actual_matches, expected_matches, "tokens: {tokens:?}");
            expected.sort_unstable();
            actual.sort_unstable();
            assert_eq!(actual, expected, "tokens: {tokens:?}");
            total_entries += actual.len();
        }
        assert!(total_entries > 100, "vacuous transition differential");
    }

    /// `^`-anchored entries carry a SentenceStart condition: they spawn at
    /// position 0 and nowhere else, and `preceded_by` entries spawn only
    /// where the previous token satisfies the predicate.
    #[test]
    fn spawn_table_records_assertion_conditions() {
        let (dense, _) = dense_for(DIFFERENTIAL_PATTERN);
        let table = dense
            .spawn_table
            .active_for_test()
            .expect("differential pattern builds an active spawn table");
        assert!(
            table
                .conditions
                .contains(&CompiledPositionAssertion::SentenceStart),
            "expected a SentenceStart condition: {:?}",
            table.conditions
        );
        assert!(
            table
                .conditions
                .iter()
                .any(|condition| matches!(condition, CompiledPositionAssertion::PreviousToken(_))),
            "expected a PreviousToken condition: {:?}",
            table.conditions
        );
        // Entries are deterministic and every entry owns a consuming
        // transition; pure pass-through closure states are excluded.
        assert!(
            table
                .entries
                .windows(2)
                .all(|pair| pair[0].state < pair[1].state)
        );
        assert!(
            table
                .entries
                .iter()
                .enumerate()
                .all(|(entry, _)| table.predicate_entry_indexes.contains(&entry))
        );
    }

    /// More distinct pre-consume assertions than a condition mask can hold
    /// forces the fallback, which must still match correctly.
    #[test]
    fn oversized_condition_sets_fall_back_to_closure_injection() {
        let mut transitions: HashMap<usize, Vec<(TransitionLabel, usize)>> = HashMap::new();
        let mut entries = Vec::new();
        for index in 0..=super::MAX_SPAWN_CONDITIONS {
            let assertion =
                PositionAssertion::PreviousToken(Box::from([crate::fsm::types::AttrValue {
                    attr: TokenAttributeIndex::Orth.into(),
                    value: crate::fsm::types::AttrValueType::Single(format!("prev-{index}").into()),
                    complement: false,
                }]));
            entries.push((TransitionLabel::assertion(assertion), index + 1));
        }
        transitions.insert(0, entries);
        let mut predicates = PredicateCatalog::default();
        let table = SpawnTable::build(
            &(0..=super::MAX_SPAWN_CONDITIONS + 1)
                .map(|state| transitions.remove(&state).unwrap_or_default())
                .collect::<Vec<_>>(),
            &mut predicates,
        );
        assert!(table.is_declined());
    }

    #[test]
    fn mixed_catalogs_build_through_the_supported_condition_limit() {
        for count in [1, 8, 32, 63, 64] {
            let (dense, _) = dense_for(&mixed_catalog_pattern(count));
            let table = dense
                .spawn_table
                .active_for_test()
                .expect("assertion branches within limit must stay active");
            assert_eq!(table.conditions.len(), count, "{count} assertion branches");
        }
    }

    #[test]
    fn sixty_five_source_shaped_conditions_cross_the_spawn_condition_limit() {
        let (dense, _) = dense_for(&mixed_catalog_pattern(65));
        let table = &dense.spawn_table;
        assert!(
            table.is_declined(),
            "the sixty-fifth condition exceeds the u64 mask"
        );
    }

    // The raw binary antichain reaches 2^(levels + 1) - 1 accepted
    // (state, mask) pairs: 4,095 at level 11 and 8,191 at level 12. The
    // compiler's epsilon bookkeeping adds states, but subset pruning keeps
    // those intermediates from moving the first declining level below 12.
    const OBSERVED_FIRST_DECLINING_LEVEL: usize = 12;

    #[test]
    fn authored_sequential_assertion_antichain_records_the_spawn_set_cliff() {
        let first_declining_level = (1..=12)
            .find(|level| {
                dense_for(&sequential_assertion_antichain_pattern(*level))
                    .0
                    .spawn_table
                    .is_declined()
            })
            .expect("twelve binary assertion levels must cross the set bound");
        assert_eq!(
            first_declining_level, OBSERVED_FIRST_DECLINING_LEVEL,
            "pin the first compiler-path level whose spawn table declines"
        );
    }

    #[test]
    fn lookaround_spawn_conditions_wait_for_predicate_match() {
        let (dense, predicates) = dense_for("p := preceded_by([text=a] [text=b]) [text=target].");
        let table = dense
            .spawn_table
            .active_for_test()
            .expect("lookaround spawn table must stay active");
        let tokens = vec![token("x", "NOUN"), token("y", "NOUN"), token("z", "NOUN")];
        let session = PredicateSession::new_unmemoized(&predicates);
        let mut out = Vec::new();
        let mut scratch = super::ExecScratch::default();
        let mut assertion_calls = 0usize;
        for index in 0..tokens.len() {
            super::inject_active_spawns(
                table,
                &session,
                &tokens,
                index,
                &mut out,
                &mut scratch,
                &mut |_, _| {
                    assertion_calls += 1;
                    true
                },
                &mut |_, _, _| {},
            );
        }
        assert!(out.is_empty());
        assert_eq!(
            assertion_calls, 0,
            "lookaround condition must not run when the guarded token predicate never matches"
        );
    }
}
