//! Executes a bound policy program over one sentence's candidates before span
//! shaping and relabeling.
//!
//! Each operation evaluates against an entry snapshot using raw spans and
//! [`RawId`] record identity, then applies its [`Decision`] list to the
//! surviving candidates.
//!
//! [`RawId`]: crate::fsm::policy_program::RawId

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use compact_str::CompactString;
use indexmap::IndexMap;

use super::policy::CatalogPolicy;
use super::policy::Terminal;
use super::policy_drops::{DropCause, DropCounts, PolicyDropReport};
use super::policy_program::{
    BoundOp, BoundOperand, BoundSubject, Criterion, DefId, Effect, Evidence, GroupIndex,
    PartitionMap, RawId, Relation,
};
use super::policy_trace::{PolicyTrace, TracedOutcome};
use super::types::Match;

/// What an operation does to one candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Keep,
    Drop,
    /// Replace the public span. Raw geometry is untouched.
    Narrow(usize, usize),
}

/// A surviving record. `raw` is the identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub raw: RawId,
    pub definition: DefId,
    pub public_start: usize,
    pub public_end: usize,
}

/// Per-sentence lookups for policy operation evaluation.
pub(crate) struct ExecContext<'a> {
    pub groups: &'a GroupIndex,
    /// Maps authored definition names (including `__policy__<fragment>`
    /// aliases) to [`DefId`].
    pub definition_of: &'a dyn Fn(&str) -> Option<DefId>,
    pub is_pattern: &'a dyn Fn(DefId) -> bool,
    /// Returns a definition's `priority_order`, defaulting to 0.
    pub priority_of: &'a dyn Fn(DefId) -> i64,
    /// Pre-resolved anchor positions for every anchor referenced by `admit`.
    pub anchors: &'a BTreeMap<&'a str, usize>,
}

/// Per-operation counters accumulated across sentences for one bound policy
/// program.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgramStats {
    per_operation: Vec<OperationCounters>,
    drops: Option<Box<DropCounts>>,
}

/// Per-operation totals summed over every sentence evaluated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OperationCounters {
    pub before: u64,
    pub after: u64,
    pub dropped: u64,
    /// Public spans narrowed by `detach`.
    pub narrowed: u64,
    /// Captures dropped by those narrowings.
    pub captures_dropped: u64,
}

impl ProgramStats {
    /// Allocates zeroed counters with one slot per operation in `program`.
    #[must_use]
    pub fn for_program(program: &super::policy_program::BoundProgram) -> Self {
        Self {
            per_operation: vec![OperationCounters::default(); program.ops.len()],
            drops: None,
        }
    }

    pub(crate) fn enable_drop_counts(&mut self) {
        self.drops = Some(Box::new(DropCounts::new()));
    }

    pub(crate) fn counts_drops(&self) -> bool {
        self.drops.is_some()
    }

    /// Pass the effective run policy. Only statement totals are available if the
    /// attribution table exceeds its budget.
    pub fn policy_drops(&self, policy: &CatalogPolicy) -> Option<PolicyDropReport> {
        self.drops
            .as_ref()
            .map(|drops| drops.report(policy.program(), policy.definitions(), &self.per_operation))
    }

    /// Each operation's counters, in authored order.
    #[must_use]
    pub fn per_operation(&self) -> &[OperationCounters] {
        &self.per_operation
    }

    pub(crate) fn merge_from(&mut self, other: Self) {
        debug_assert!(other.drops.is_none());
        debug_assert_eq!(self.per_operation.len(), other.per_operation.len());
        for (total, sentence) in self.per_operation.iter_mut().zip(other.per_operation) {
            total.before += sentence.before;
            total.after += sentence.after;
            total.dropped += sentence.dropped;
            total.narrowed += sentence.narrowed;
            total.captures_dropped += sentence.captures_dropped;
        }
    }

    /// Accumulates one operation's candidate counts; ignores out-of-range indices.
    pub(crate) fn record(&mut self, index: usize, before: usize, after: usize) {
        let Some(counters) = self.per_operation.get_mut(index) else {
            return;
        };
        counters.before += before as u64;
        counters.after += after as u64;
        counters.dropped += before.saturating_sub(after) as u64;
    }

    /// Accumulates narrowing counts and captures dropped relative to each
    /// candidate's current public span.
    pub(crate) fn record_reshape(
        &mut self,
        index: usize,
        snapshot: &[Candidate],
        decisions: &[Decision],
        raw: &[Match],
    ) {
        let Some(counters) = self.per_operation.get_mut(index) else {
            return;
        };
        for (candidate, decision) in snapshot.iter().zip(decisions) {
            let Decision::Narrow(start, end) = *decision else {
                continue;
            };
            counters.narrowed += 1;
            counters.captures_dropped += u64::from(captures_dropped_by(candidate, start, end, raw));
        }
    }
}

fn captures_dropped_by(candidate: &Candidate, start: usize, end: usize, raw: &[Match]) -> u32 {
    let within = |capture: &crate::fsm::types::Capture, start: usize, end: usize| {
        start <= capture.start && capture.end <= end
    };
    u32::try_from(
        raw[candidate.raw.index()]
            .captures
            .iter()
            .filter(|capture| {
                within(capture, candidate.public_start, candidate.public_end)
                    && !within(capture, start, end)
            })
            .count(),
    )
    .unwrap_or(u32::MAX)
}

/// Resolves operand candidates for `subject`, excluding `subject` itself.
fn operands_for(
    operand: BoundOperand,
    evidence: Evidence,
    raw: &[Match],
    snapshot: &[Candidate],
    subject: RawId,
    context: &ExecContext<'_>,
) -> Vec<RawId> {
    let pool: Vec<RawId> = match evidence {
        Evidence::Raw => (0..raw.len()).map(RawId).collect(),
        Evidence::Current => snapshot.iter().map(|candidate| candidate.raw).collect(),
    };
    let wanted = context.groups.expand_operand(operand);
    pool.into_iter()
        .filter(|id| *id != subject)
        .filter(|id| {
            (context.definition_of)(&raw[id.index()].pattern)
                .is_some_and(|definition| wanted.contains(&definition))
        })
        .collect()
}

fn decide_operation(
    op: &BoundOp,
    raw: &[Match],
    snapshot: &[Candidate],
    context: &ExecContext<'_>,
    attribution: Option<(usize, &mut DropCounts)>,
) -> Vec<Decision> {
    match op {
        BoundOp::Resolve {
            subject,
            rank,
            partition,
            ..
        } => {
            let selected = selected(*subject, snapshot, context);
            match attribution {
                Some((statement, drops)) => decide_resolve(
                    &selected,
                    snapshot,
                    raw,
                    rank,
                    partition.as_ref(),
                    context,
                    (
                        |cohort| cohort_definition(cohort, snapshot, raw),
                        |cohort, witness| {
                            let cause = witness
                                .filter(|_| uniform_span(cohort, snapshot, raw))
                                .map_or(DropCause::Ambiguous, DropCause::Witness);
                            for &position in cohort {
                                drops.record(statement, snapshot[position].definition, cause);
                            }
                        },
                    ),
                ),
                None => decide_resolve(
                    &selected,
                    snapshot,
                    raw,
                    rank,
                    partition.as_ref(),
                    context,
                    (|_| (), |_, ()| {}),
                ),
            }
        }
        BoundOp::Associate {
            effect,
            subject,
            operand,
            relation,
            evidence,
            ..
        } => decide_associate(
            *effect, *subject, *operand, *relation, *evidence, raw, snapshot, context,
        ),
        BoundOp::Admit {
            subject,
            terminal,
            anchor,
            ..
        } => decide_admit(*subject, *terminal, anchor, snapshot, context),
    }
}

/// Evaluates `admit` against each selected candidate's current public end.
fn decide_admit(
    subject: BoundSubject,
    terminal: Terminal,
    anchor: &str,
    snapshot: &[Candidate],
    context: &ExecContext<'_>,
) -> Vec<Decision> {
    let position = *context
        .anchors
        .get(anchor)
        .expect("resolved at the seam from this program's own operations");
    let mut decisions = vec![Decision::Keep; snapshot.len()];
    for position_in_snapshot in selected(subject, snapshot, context) {
        if !terminal.admits(snapshot[position_in_snapshot].public_end, position) {
            decisions[position_in_snapshot] = Decision::Drop;
        }
    }
    decisions
}

fn selected(
    subject: BoundSubject,
    snapshot: &[Candidate],
    context: &ExecContext<'_>,
) -> Vec<usize> {
    snapshot
        .iter()
        .enumerate()
        .filter(|(_, candidate)| selects(subject, candidate.definition, context))
        .map(|(position, _)| position)
        .collect()
}

fn selects(subject: BoundSubject, definition: DefId, context: &ExecContext<'_>) -> bool {
    context.groups.selects(subject, definition)
        && (!matches!(subject, BoundSubject::Patterns) || (context.is_pattern)(definition))
}

fn stable_predecessors(
    subject: BoundSubject,
    operand: BoundOperand,
    raw: &[Match],
    snapshot: &[Candidate],
    context: &ExecContext<'_>,
) -> Vec<Decision> {
    let evidence = context.groups.expand_operand(operand);
    let mut positions: Vec<_> = (0..snapshot.len()).collect();
    positions.sort_unstable_by_key(|&position| raw[snapshot[position].raw.index()].start);
    let mut ends = BTreeSet::new();
    let mut decisions = vec![Decision::Keep; snapshot.len()];
    // An adjacent predecessor has a nonempty raw span and a strictly earlier
    // start, so its final survival is settled before it can support a record.
    for position in positions {
        let candidate = &snapshot[position];
        let span = &raw[candidate.raw.index()];
        if selects(subject, candidate.definition, context) && !ends.contains(&span.start) {
            decisions[position] = Decision::Drop;
        } else if evidence.binary_search(&candidate.definition).is_ok() {
            ends.insert(span.end);
        }
    }
    decisions
}

fn decide_associate(
    effect: Effect,
    subject: BoundSubject,
    operand: BoundOperand,
    relation: Relation,
    evidence: Evidence,
    raw: &[Match],
    snapshot: &[Candidate],
    context: &ExecContext<'_>,
) -> Vec<Decision> {
    if effect == Effect::RequireStable {
        return stable_predecessors(subject, operand, raw, snapshot, context);
    }
    let mut decisions = vec![Decision::Keep; snapshot.len()];
    for position in selected(subject, snapshot, context) {
        let candidate = &snapshot[position];
        let operands = operands_for(operand, evidence, raw, snapshot, candidate.raw, context);
        let subject_raw = &raw[candidate.raw.index()];
        decisions[position] = match effect {
            Effect::Exclude | Effect::Require | Effect::RequireStable => {
                let held = holds(relation, subject_raw, &operands, raw);
                if held == (effect == Effect::Exclude) {
                    Decision::Drop
                } else {
                    Decision::Keep
                }
            }
            Effect::Detach => decide_detach(relation, subject_raw, candidate, &operands, raw),
        };
    }
    decisions
}

/// A detachable operand shares one edge with the raw subject and leaves at
/// least one token in the raw subject. Apply that boundary to the current
/// public span so a later `detach` cannot restore tokens an earlier one removed.
fn decide_detach(
    relation: Relation,
    subject: &Match,
    candidate: &Candidate,
    operands: &[RawId],
    raw: &[Match],
) -> Decision {
    let regions = operands.iter().map(|id| &raw[id.index()]);
    match relation {
        Relation::AtEnd => regions
            .filter(|operand| operand.end == subject.end && operand.start > subject.start)
            .map(|operand| operand.start)
            .min()
            .map_or(Decision::Keep, |start| {
                Decision::Narrow(candidate.public_start, candidate.public_end.min(start))
            }),
        Relation::AtStart => regions
            .filter(|operand| operand.start == subject.start && operand.end < subject.end)
            .map(|operand| operand.end)
            .max()
            .map_or(Decision::Keep, |end| {
                Decision::Narrow(candidate.public_start.max(end), candidate.public_end)
            }),
        // Rejected at compile time: `detach` removes a region at an edge, and
        // the other four relations name no such region.
        Relation::After | Relation::Before | Relation::Within | Relation::InSentence => {
            Decision::Keep
        }
    }
}

/// Evaluates `relation` between raw spans of `subject` and `operands`;
/// `InSentence` holds iff `operands` is non-empty.
fn holds(relation: Relation, subject: &Match, operands: &[RawId], raw: &[Match]) -> bool {
    operands.iter().any(|id| {
        let operand = &raw[id.index()];
        match relation {
            Relation::AtStart => operand.start == subject.start,
            Relation::AtEnd => operand.end == subject.end,
            Relation::After => operand.start == subject.end,
            Relation::Before => operand.end == subject.start,
            Relation::Within => operand.start < subject.end && subject.start < operand.end,
            Relation::InSentence => true,
        }
    })
}

/// Evaluates `resolve` over raw spans, dropping contestants that overlap an
/// already-kept higher-ranked cohort. Partitioned resolves run independently
/// per class and leave unmapped definitions untouched.
fn decide_resolve<W: Copy>(
    selected: &[usize],
    snapshot: &[Candidate],
    raw: &[Match],
    rank: &[Criterion],
    partition: Option<&PartitionMap>,
    context: &ExecContext<'_>,
    mut observe: (impl Fn(&[usize]) -> W, impl FnMut(&[usize], W)),
) -> Vec<Decision> {
    let mut decisions = vec![Decision::Keep; snapshot.len()];
    match partition {
        None => contest(
            &mut decisions,
            selected,
            snapshot,
            raw,
            rank,
            context,
            &mut observe,
        ),
        Some(classes) => {
            // A `BTreeMap` makes class order a property of class names rather
            // than snapshot order.
            let mut by_class: BTreeMap<&CompactString, Vec<usize>> = BTreeMap::new();
            for &position in selected {
                if let Some(class) = partition_class_of(classes, &snapshot[position], raw) {
                    by_class.entry(class).or_default().push(position);
                }
            }
            for members in by_class.values() {
                contest(
                    &mut decisions,
                    members,
                    snapshot,
                    raw,
                    rank,
                    context,
                    &mut observe,
                );
            }
        }
    }
    decisions
}

fn partition_class_of<'a>(
    classes: &'a PartitionMap,
    candidate: &Candidate,
    raw: &[Match],
) -> Option<&'a CompactString> {
    classes.get(raw[candidate.raw.index()].pattern.as_str())
}

fn contest<W: Copy>(
    decisions: &mut [Decision],
    selected: &[usize],
    snapshot: &[Candidate],
    raw: &[Match],
    rank: &[Criterion],
    context: &ExecContext<'_>,
    observe: &mut (impl Fn(&[usize]) -> W, impl FnMut(&[usize], W)),
) {
    let mut order: Vec<usize> = selected.to_vec();
    order.sort_by(|&left, &right| {
        compare_by_rank(&snapshot[left], &snapshot[right], raw, rank, context)
    });

    for position in &order {
        decisions[*position] = Decision::Drop;
    }

    let mut kept: Vec<(usize, usize, W)> = Vec::new();
    let mut cursor = 0;
    while cursor < order.len() {
        let cohort_end = (cursor + 1..order.len())
            .find(|&next| {
                compare_by_rank(
                    &snapshot[order[cursor]],
                    &snapshot[order[next]],
                    raw,
                    rank,
                    context,
                ) != std::cmp::Ordering::Equal
            })
            .unwrap_or(order.len());
        let candidate = &raw[snapshot[order[cursor]].raw.index()];
        let cohort = &order[cursor..cohort_end];
        let blocker = kept
            .iter()
            .find(|&&(start, end, _)| candidate.start < end && start < candidate.end);
        if let Some(&(_, _, witness)) = blocker {
            observe.1(cohort, witness);
        } else {
            kept.push((candidate.start, candidate.end, observe.0(cohort)));
            for &position in cohort {
                decisions[position] = Decision::Keep;
            }
        }
        cursor = cohort_end;
    }
}

fn uniform_span(cohort: &[usize], snapshot: &[Candidate], raw: &[Match]) -> bool {
    let first = &raw[snapshot[cohort[0]].raw.index()];
    cohort[1..].iter().all(|&position| {
        let other = &raw[snapshot[position].raw.index()];
        other.start == first.start && other.end == first.end
    })
}

fn cohort_definition(cohort: &[usize], snapshot: &[Candidate], raw: &[Match]) -> Option<DefId> {
    let definition = snapshot[cohort[0]].definition;
    (uniform_span(cohort, snapshot, raw)
        && cohort[1..]
            .iter()
            .all(|&position| snapshot[position].definition == definition))
    .then_some(definition)
}

/// Compares two candidates by `rank` over raw spans; equal-ranked cohorts
/// survive or drop together.
fn compare_by_rank(
    left: &Candidate,
    right: &Candidate,
    raw: &[Match],
    rank: &[Criterion],
    context: &ExecContext<'_>,
) -> Ordering {
    let (left_raw, right_raw) = (&raw[left.raw.index()], &raw[right.raw.index()]);
    let width = |record: &Match| record.end - record.start;
    for criterion in rank {
        let ordering = match criterion {
            Criterion::Longest => width(right_raw).cmp(&width(left_raw)),
            Criterion::Shortest => width(left_raw).cmp(&width(right_raw)),
            // Lower wins, matching `priority_order`'s documented sense.
            Criterion::PriorityOrder => {
                (context.priority_of)(left.definition).cmp(&(context.priority_of)(right.definition))
            }
            Criterion::MetadataOrder(order) => order
                .ranks
                .get(left.definition.index())
                .cmp(&order.ranks.get(right.definition.index())),
            Criterion::Start => left_raw.start.cmp(&right_raw.start),
            Criterion::End => left_raw.end.cmp(&right_raw.end),
            Criterion::Pattern => left_raw.pattern.cmp(&right_raw.pattern),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

/// Executes bound policy operations in authored order against entry snapshots.
pub(crate) fn run_program(
    ops: &[BoundOp],
    raw: &[Match],
    current: Vec<Candidate>,
    context: &ExecContext<'_>,
    stats: &mut ProgramStats,
    mut trace: Option<&mut PolicyTrace>,
) -> Vec<Candidate> {
    let mut current = current;
    let mut traced: Vec<Option<usize>> = match trace.as_deref_mut() {
        Some(trace) => current
            .iter()
            .map(|candidate| {
                let record = &raw[candidate.raw.index()];
                trace.open(&record.pattern, record.start, record.end)
            })
            .collect(),
        None => Vec::new(),
    };

    for (index, op) in ops.iter().enumerate() {
        let snapshot = current.clone();
        let decisions = decide_operation(
            op,
            raw,
            &snapshot,
            context,
            stats.drops.as_deref_mut().map(|drops| (index, drops)),
        );
        if !matches!(op, BoundOp::Resolve { .. })
            && let Some(drops) = stats.drops.as_deref_mut()
        {
            for (candidate, decision) in snapshot.iter().zip(&decisions) {
                if matches!(decision, Decision::Drop) {
                    drops.record(index, candidate.definition, DropCause::Statement);
                }
            }
        }
        debug_assert_eq!(
            decisions.len(),
            snapshot.len(),
            "one decision per snapshot entry"
        );

        if let Some(trace) = trace.as_deref_mut() {
            observe_operation(
                trace, &traced, index, op, &snapshot, &decisions, raw, context,
            );
        }

        let before = current.len();
        stats.record_reshape(index, &snapshot, &decisions, raw);
        let next = apply_decisions(snapshot, &decisions);
        if trace.is_some() {
            traced = traced
                .into_iter()
                .zip(&decisions)
                .filter(|(_, decision)| !matches!(decision, Decision::Drop))
                .map(|(record, _)| record)
                .collect();
        }
        stats.record(index, before, next.len());
        current = next;
    }
    current
}

#[allow(clippy::too_many_arguments)]
fn observe_operation(
    trace: &mut PolicyTrace,
    traced: &[Option<usize>],
    index: usize,
    op: &BoundOp,
    snapshot: &[Candidate],
    decisions: &[Decision],
    raw: &[Match],
    context: &ExecContext<'_>,
) {
    let mut selected_positions = selected(op.subject(), snapshot, context);
    // Unmapped definitions in a partitioned resolve are unselected.
    if let BoundOp::Resolve {
        partition: Some(classes),
        ..
    } = op
    {
        selected_positions
            .retain(|&position| partition_class_of(classes, &snapshot[position], raw).is_some());
    }
    for (position, (record, decision)) in traced.iter().zip(decisions).enumerate() {
        let Some(record) = *record else { continue };
        let outcome = match *decision {
            Decision::Narrow(start, end) => TracedOutcome::Narrowed {
                start,
                end,
                captures_dropped: captures_dropped_by(&snapshot[position], start, end, raw),
            },
            Decision::Drop => TracedOutcome::Dropped,
            Decision::Keep if selected_positions.contains(&position) => TracedOutcome::Kept,
            Decision::Keep => TracedOutcome::NotSelected,
        };
        trace.observe(record, index, outcome);
    }
}

fn apply_decisions(snapshot: Vec<Candidate>, decisions: &[Decision]) -> Vec<Candidate> {
    snapshot
        .into_iter()
        .zip(decisions)
        .filter_map(|(candidate, decision)| match *decision {
            Decision::Keep => Some(candidate),
            Decision::Drop => None,
            Decision::Narrow(start, end) => Some(Candidate {
                public_start: start,
                public_end: end,
                ..candidate
            }),
        })
        .collect()
}

/// Resolves an authored name to its [`DefId`], mapping `__policy__` emitters
/// to their observed fragment.
pub(crate) fn definition_of(
    name: &str,
    domain: &super::policy_program::DefinitionDomain,
    hidden: &IndexMap<CompactString, CompactString>,
) -> Option<DefId> {
    match hidden.get(name) {
        Some(observed) => domain.id(observed),
        None => domain.id(name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsm::policy_program::{BoundOperand, DefinitionDomain, GroupId};

    fn domain() -> DefinitionDomain {
        DefinitionDomain::new([
            ("a", true, true),
            ("b", true, true),
            ("N", false, false),
            ("__policy__N", false, false),
        ])
    }

    fn groups() -> GroupIndex {
        GroupIndex::from_definition_groups(&[
            vec![CompactString::new("g")],
            vec![CompactString::new("g")],
            Vec::new(),
            Vec::new(),
        ])
    }

    fn raw(names: &[&str]) -> Vec<Match> {
        names
            .iter()
            .enumerate()
            .map(|(index, pattern)| Match {
                witnesses: Box::default(),
                pattern: CompactString::new(*pattern),
                start: index,
                end: index + 1,
                captures: Box::default(),
                graph_bindings: Box::default(),
                interpretations: Box::default(),
                lexical: None,
            })
            .collect()
    }

    fn candidate(raw: usize, definition: usize) -> Candidate {
        Candidate {
            raw: RawId(raw),
            definition: DefId(definition),
            public_start: raw,
            public_end: raw + 1,
        }
    }

    fn context<'a>(
        groups: &'a GroupIndex,
        definition_of: &'a dyn Fn(&str) -> Option<DefId>,
        priority_of: &'a dyn Fn(DefId) -> i64,
        anchors: &'a BTreeMap<&'a str, usize>,
    ) -> ExecContext<'a> {
        ExecContext {
            groups,
            definition_of,
            is_pattern: &|_| true,
            priority_of,
            anchors,
        }
    }

    fn no_anchors() -> BTreeMap<&'static str, usize> {
        BTreeMap::new()
    }

    fn aliases() -> IndexMap<CompactString, CompactString> {
        let mut hidden = IndexMap::new();
        hidden.insert(CompactString::new("__policy__N"), CompactString::new("N"));
        hidden
    }

    #[test]
    fn an_evidence_emitter_resolves_to_the_fragment_it_observes() {
        let domain = domain();
        let hidden = aliases();
        assert_eq!(
            definition_of("__policy__N", &domain, &hidden),
            Some(DefId(2)),
            "the emitter must answer with `N`'s id, not its own"
        );
    }

    #[test]
    fn an_ordinary_definition_resolves_to_itself() {
        let domain = domain();
        let hidden = aliases();
        assert_eq!(definition_of("b", &domain, &hidden), Some(DefId(1)));
    }

    #[test]
    fn a_name_this_catalog_does_not_declare_resolves_to_nothing() {
        let domain = domain();
        let hidden = aliases();
        assert_eq!(definition_of("absent", &domain, &hidden), None);
    }

    #[test]
    fn a_subject_is_never_its_own_operand() {
        let (domain, groups, hidden, anchors) = (domain(), groups(), aliases(), no_anchors());
        let definition_of = |name: &str| definition_of(name, &domain, &hidden);
        let priority_of = |_: DefId| 0;
        let context = context(&groups, &definition_of, &priority_of, &anchors);
        let raw = raw(&["a", "a"]);

        assert_eq!(
            operands_for(
                BoundOperand::Def(DefId(0)),
                Evidence::Raw,
                &raw,
                &[],
                RawId(0),
                &context,
            ),
            vec![RawId(1)],
            "`a` selecting `@a` selects only the other record"
        );
    }

    #[test]
    fn a_match_of_another_definition_is_not_an_operand() {
        let (domain, groups, hidden, anchors) = (domain(), groups(), aliases(), no_anchors());
        let definition_of = |name: &str| definition_of(name, &domain, &hidden);
        let priority_of = |_: DefId| 0;
        let context = context(&groups, &definition_of, &priority_of, &anchors);
        let raw = raw(&["a", "b", "__policy__N"]);

        assert_eq!(
            operands_for(
                BoundOperand::Def(DefId(2)),
                Evidence::Raw,
                &raw,
                &[],
                RawId(0),
                &context,
            ),
            vec![RawId(2)],
            "`@N` selects its emitter's record and nothing else"
        );
    }

    #[test]
    fn a_group_operand_selects_every_member() {
        let (domain, groups, hidden, anchors) = (domain(), groups(), aliases(), no_anchors());
        let definition_of = |name: &str| definition_of(name, &domain, &hidden);
        let priority_of = |_: DefId| 0;
        let context = context(&groups, &definition_of, &priority_of, &anchors);
        let raw = raw(&["a", "b", "__policy__N"]);

        assert_eq!(
            operands_for(
                BoundOperand::Group(GroupId(0)),
                Evidence::Raw,
                &raw,
                &[],
                RawId(0),
                &context,
            ),
            vec![RawId(1)],
            "`%g` holds `a` and `b`; the subject's own record is still excluded"
        );
    }

    #[test]
    fn current_evidence_draws_from_the_snapshot_rather_than_the_raw_slice() {
        let (domain, groups, hidden, anchors) = (domain(), groups(), aliases(), no_anchors());
        let definition_of = |name: &str| definition_of(name, &domain, &hidden);
        let priority_of = |_: DefId| 0;
        let context = context(&groups, &definition_of, &priority_of, &anchors);
        let raw = raw(&["a", "b", "b"]);
        let snapshot = vec![candidate(0, 0), candidate(1, 1)];

        assert_eq!(
            operands_for(
                BoundOperand::Def(DefId(1)),
                Evidence::Current,
                &raw,
                &snapshot,
                RawId(0),
                &context,
            ),
            vec![RawId(1)],
        );
        assert_eq!(
            operands_for(
                BoundOperand::Def(DefId(1)),
                Evidence::Raw,
                &raw,
                &snapshot,
                RawId(0),
                &context,
            ),
            vec![RawId(1), RawId(2)],
            "the raw slice is immutable and still holds the suppressed record"
        );
    }

    #[test]
    fn dropping_and_narrowing_leave_identity_untouched() {
        let wide = Candidate {
            raw: RawId(2),
            definition: DefId(1),
            public_start: 2,
            public_end: 6,
        };
        let survivors = apply_decisions(
            vec![candidate(0, 0), candidate(1, 1), wide],
            &[Decision::Keep, Decision::Drop, Decision::Narrow(3, 5)],
        );
        assert_eq!(
            survivors,
            vec![
                candidate(0, 0),
                Candidate {
                    raw: RawId(2),
                    definition: DefId(1),
                    public_start: 3,
                    public_end: 5,
                },
            ],
            "the narrowed record takes the decision's span and keeps its \
             `raw` and `definition`"
        );
    }

    #[test]
    fn counters_are_sized_for_the_program_and_accumulate_across_sentences() {
        let mut stats = ProgramStats {
            per_operation: vec![OperationCounters::default(); 2],
            drops: None,
        };
        stats.record(0, 5, 3);
        stats.record(0, 4, 4);
        stats.record(1, 3, 0);

        assert_eq!(
            stats.per_operation()[0],
            OperationCounters {
                before: 9,
                after: 7,
                dropped: 2,
                narrowed: 0,
                captures_dropped: 0,
            },
        );
        assert_eq!(stats.per_operation()[1].dropped, 3);
    }

    #[test]
    fn recording_against_a_program_these_counters_were_not_built_for_is_inert() {
        let mut stats = ProgramStats::default();
        stats.record(7, 5, 0);
        assert!(stats.per_operation().is_empty());
    }

    const TOTAL_RANK: [Criterion; 4] = [
        Criterion::Longest,
        Criterion::Start,
        Criterion::End,
        Criterion::Pattern,
    ];

    // Deduplicates on `(pattern, start, end)` to match `MatchSink`.
    fn distinct_records(triples: &[(usize, usize, usize)]) -> (Vec<Match>, Vec<Candidate>) {
        let mut seen = std::collections::BTreeSet::new();
        let mut raw = Vec::new();
        let mut candidates = Vec::new();
        for &(start, width, pattern) in triples {
            let end = start + width + 1;
            let name = CompactString::new(format!("p{pattern}"));
            if !seen.insert((name.clone(), start, end)) {
                continue;
            }
            candidates.push(Candidate {
                raw: RawId(raw.len()),
                definition: DefId(pattern),
                public_start: start,
                public_end: end,
            });
            raw.push(Match {
                witnesses: Box::default(),
                pattern: name,
                start,
                end,
                captures: Box::default(),
                graph_bindings: Box::default(),
                interpretations: Box::default(),
                lexical: None,
            });
        }
        (raw, candidates)
    }

    #[test]
    fn first_resolve_witness_survives_attribution_even_when_later_dropped() {
        use crate::fsm::{
            Capture, PatternSource, PolicyStats, apply_policy_records, compile_catalog,
        };
        use crate::token_match::TokenInfo;

        let compiled = compile_catalog(
            PatternSource::named(
                "fixture.lx",
                r#"
layer: "shared"
early := [text=a] [text=b].
layer: "shared"
late := [text=d] [text=e].
layer: "shared"
priority_order: 1
spanning := [text=b] [text=c] [text=d].
layer: "other"
other := [text=b] [text=c] [text=d].
layer: "reshape"
detachable := [text=d] [text=e].
fragment TAIL := [text=e].
policy
  resolve all partition: layer, rank: [priority_order, start, end, pattern].
  detach @detachable with: @TAIL, relation: at_end, evidence: raw.
  admit @early terminal: {exact: true, anchor: sentence_end}.
  require @other with: @early, relation: after, evidence: current.
end
"#,
            ),
            Default::default(),
        )
        .unwrap();
        let matcher = &compiled.matcher;
        let policy = matcher.catalog_policy();
        let tokens = ["a", "b", "c", "d", "e"].map(|text| TokenInfo::default().with_orth(text));
        let mut matches = matcher.try_find_matches(&tokens).unwrap();
        let tied = matches
            .iter()
            .find(|record| record.pattern == "spanning")
            .unwrap()
            .clone();
        let mut tied = tied;
        tied.captures = vec![Capture {
            name: "x".into(),
            path: "x".into(),
            start: 1,
            end: 2,
        }]
        .into_boxed_slice();
        matches.push(tied);
        matches.sort_by(|a, b| (a.start, a.end, &a.pattern).cmp(&(b.start, b.end, &b.pattern)));
        let anchors = matcher.anchor_positions(&tokens);
        let publish = |counters: &mut ProgramStats| {
            apply_policy_records(
                policy,
                &matches,
                &tokens,
                &anchors,
                &mut PolicyStats::default(),
                counters,
                None,
            )
            .unwrap()
        };
        let mut baseline = ProgramStats::for_program(policy.program());
        let mut instrumented = ProgramStats::for_program(policy.program());
        instrumented.enable_drop_counts();
        let expected = publish(&mut baseline);
        assert_eq!(publish(&mut instrumented), expected);
        assert_eq!(instrumented.per_operation(), baseline.per_operation());
        assert_eq!(instrumented.per_operation()[1].narrowed, 1);
        let report = instrumented.policy_drops(policy).unwrap();
        assert_eq!(
            report
                .rows
                .unwrap()
                .into_iter()
                .map(|row| (row.statement, row.dropped_definition, row.cause, row.count))
                .collect::<Vec<_>>(),
            [
                (
                    1,
                    "spanning".into(),
                    super::super::PolicyDropCause::ResolveWitness {
                        witness: "early".into()
                    },
                    2
                ),
                (
                    3,
                    "early".into(),
                    super::super::PolicyDropCause::Statement,
                    1
                ),
                (
                    4,
                    "other".into(),
                    super::super::PolicyDropCause::Statement,
                    1
                ),
            ],
        );
    }

    #[test]
    fn resolve_attribution_marks_mixed_raw_cohorts() {
        let (raw, candidates) = distinct_records(&[(0, 2, 0), (1, 2, 1), (0, 0, 2)]);
        let groups = GroupIndex::empty();
        let anchors = no_anchors();
        let context = context(&groups, &|_| None, &|_| 0, &anchors);
        let mut observed = Vec::new();
        let decisions = decide_resolve(
            &[0, 1, 2],
            &candidates,
            &raw,
            &[Criterion::Longest],
            None,
            &context,
            (
                |cohort| cohort_definition(cohort, &candidates, &raw),
                |cohort, witness| observed.push((cohort.to_vec(), witness)),
            ),
        );
        assert_eq!(decisions, [Decision::Keep, Decision::Keep, Decision::Drop]);
        assert_eq!(observed, [(vec![2], None)]);
    }

    proptest::proptest! {
        #[test]
        fn the_rank_comparator_is_a_strict_total_order(
            triples in proptest::collection::vec((0usize..6, 0usize..4, 0usize..3), 0..12),
        ) {
            let (raw, candidates) = distinct_records(&triples);
            let groups = GroupIndex::empty();
            let definition_of = |_: &str| None;
            let priority_of = |_: DefId| 0;
            let anchors = no_anchors();
            let context = context(&groups, &definition_of, &priority_of, &anchors);
            let cmp = |left: &Candidate, right: &Candidate| {
                compare_by_rank(left, right, &raw, &TOTAL_RANK, &context)
            };

            for left in &candidates {
                proptest::prop_assert_eq!(cmp(left, left), Ordering::Equal, "reflexive");
                for right in &candidates {
                    proptest::prop_assert_eq!(
                        cmp(left, right),
                        cmp(right, left).reverse(),
                        "antisymmetric"
                    );
                    proptest::prop_assert_eq!(
                        cmp(left, right) == Ordering::Equal,
                        left.raw == right.raw,
                        "total on distinct records"
                    );
                    for third in &candidates {
                        if cmp(left, right) != Ordering::Greater
                            && cmp(right, third) != Ordering::Greater
                        {
                            proptest::prop_assert_ne!(
                                cmp(left, third),
                                Ordering::Greater,
                                "transitive"
                            );
                        }
                    }
                }
            }
        }
    }
}
