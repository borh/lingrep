//! Advances the NFA frontier and evaluates epsilon closures.

use super::assertion::AssertionLookup;
#[cfg(test)]
use super::assertion::NoAssertions;
use super::dense::{DenseMachine, ResolvedClosure};
use super::emit::{DenseSpan, MatchSink};
use super::predicate::{CompiledPositionAssertion, PREDICATE_SITE_DENSE_MAIN, PredicateSession};
use super::resource::{MatchResourceError, OutputBudget};
use super::spawn;
use crate::token_match::{AttributeKey, SequenceToken, TokenInfoTrait, TokenSequence};
use compact_str::CompactString;
use log::{debug, trace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveState {
    pub(crate) state: u32,
    pub(crate) start_token: u32,
}

fn form_key() -> &'static AttributeKey {
    static FORM: std::sync::LazyLock<AttributeKey> =
        std::sync::LazyLock::new(|| AttributeKey::new("text").expect("form is canonical"));
    &FORM
}

#[derive(Default)]
pub(crate) struct ExecScratch {
    /// Generation-stamped visited marks (state id -> generation).
    visited: Vec<u32>,
    visit_generation: u32,
    closure_work: Vec<u32>,
    /// The two frontier buffers the position loop swaps between, held here so
    /// that each sentence reuses their allocations.
    frontier: Vec<ActiveState>,
    frontier_next: Vec<ActiveState>,
    /// Per-position spawn candidate bitset, reused across positions so the
    /// dispatched injection path allocates nothing per token.
    spawn_candidates: Vec<u64>,
    /// Consuming-transition successors of one position, cleared per position.
    next_states: Vec<ActiveState>,
}

impl ExecScratch {
    /// The candidate bitset, grown once to `words` and reused thereafter.
    ///
    /// The contents are not cleared: `SpawnDispatch::candidates` overwrites
    /// every word it is given.
    pub(crate) fn spawn_candidates(&mut self, words: usize) -> &mut [u64] {
        if self.spawn_candidates.len() < words {
            self.spawn_candidates.resize(words, 0);
        }
        &mut self.spawn_candidates[..words]
    }
}

thread_local! {
    static EXEC_SCRATCH: std::cell::RefCell<ExecScratch> =
        std::cell::RefCell::new(ExecScratch::default());

}

#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ExecScratchCapacities {
    pub visited: usize,
    pub closure_work: usize,
    pub frontier: usize,
    pub frontier_next: usize,
    pub spawn_candidates: usize,
    pub next_states: usize,
}

#[cfg(test)]
pub(crate) fn exec_scratch_capacities() -> ExecScratchCapacities {
    EXEC_SCRATCH.with(|cell| {
        let scratch = cell.borrow();
        ExecScratchCapacities {
            visited: scratch.visited.capacity(),
            closure_work: scratch.closure_work.capacity(),
            frontier: scratch.frontier.capacity(),
            frontier_next: scratch.frontier_next.capacity(),
            spawn_candidates: scratch.spawn_candidates.capacity(),
            next_states: scratch.next_states.capacity(),
        }
    })
}

/// Release the current thread's reusable execution scratch.
pub(crate) fn clear_exec_scratch() {
    EXEC_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        scratch.visited.clear();
        scratch.visited.shrink_to_fit();
        scratch.closure_work.clear();
        scratch.closure_work.shrink_to_fit();
        scratch.frontier.clear();
        scratch.frontier.shrink_to_fit();
        scratch.frontier_next.clear();
        scratch.frontier_next.shrink_to_fit();
        scratch.spawn_candidates.clear();
        scratch.spawn_candidates.shrink_to_fit();
        scratch.next_states.clear();
        scratch.next_states.shrink_to_fit();
        scratch.visit_generation = 0;
    });
}

impl ExecScratch {
    /// Take the thread's scratch, prepared for a fresh `find_matches` call.
    fn take_for_call(dense: &DenseMachine) -> Self {
        let mut scratch = EXEC_SCRATCH.with(|cell| std::mem::take(&mut *cell.borrow_mut()));

        if scratch.visited.len() < dense.state_count() {
            scratch.visited.resize(dense.state_count(), 0);
        }
        scratch
    }

    /// Return the scratch to the thread-local for the next call.
    fn recycle(self) {
        EXEC_SCRATCH.with(|cell| *cell.borrow_mut() = self);
    }

    /// Bump the generation so previous visited marks expire.
    #[inline(always)]
    fn begin_generation(&mut self) {
        self.visit_generation = self.visit_generation.wrapping_add(1);
        if self.visit_generation == 0 {
            self.visited.fill(0);
            self.visit_generation = 1;
        }
    }

    #[inline(always)]
    fn mark_visited(&mut self, state: usize) -> bool {
        let seen = self.visited[state] == self.visit_generation;
        if !seen {
            self.visited[state] = self.visit_generation;
        }
        !seen
    }
}

#[cfg(test)]
pub(crate) fn find_matches_dense<S: TokenSequence + ?Sized>(
    dense: &DenseMachine,
    predicates: &PredicateSession<'_>,
    tokens: &S,
) -> Vec<DenseSpan> {
    try_find_matches_dense(
        &OutputBudget::default(),
        dense,
        predicates,
        tokens,
        &mut NoAssertions,
    )
    .expect("matching exceeded its resource budget")
}

pub(crate) fn try_find_matches_dense<S: TokenSequence + ?Sized, A: AssertionLookup>(
    output: &OutputBudget<'_>,
    dense: &DenseMachine,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    assertions: &mut A,
) -> Result<Vec<DenseSpan>, MatchResourceError> {
    find_matches_internal(
        output,
        dense,
        predicates,
        tokens,
        &mut |_, _, _| {},
        assertions,
    )
}

/// Matches like [`try_find_matches_dense`] and also returns every
/// accepted consuming transition as `(state, token_index, next_state)`.
#[cfg(test)]
pub(crate) fn find_matches_with_transitions_dense<S: TokenSequence + ?Sized>(
    dense: &DenseMachine,
    predicates: &PredicateSession<'_>,
    tokens: &S,
) -> (Vec<DenseSpan>, Vec<(usize, usize, usize)>) {
    let mut transitions = Vec::new();
    let matches = find_matches_internal(
        &OutputBudget::default(),
        dense,
        predicates,
        tokens,
        &mut |state, index, next_state| transitions.push((state, index, next_state)),
        &mut NoAssertions,
    )
    .expect("matching exceeded its resource budget");
    (matches, transitions)
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn advance_frontier<S: TokenSequence + ?Sized, T>(
    dense: &DenseMachine,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    index: usize,
    index_u32: u32,
    current_states: &[ActiveState],
    next_states: &mut Vec<ActiveState>,
    on_transition: &mut T,
) where
    T: FnMut(usize, usize, usize),
{
    for &current_state in current_states {
        let state = current_state.state as usize;
        let start_token = if state == 0 {
            index_u32
        } else {
            current_state.start_token
        };
        for &edge in dense.consume_edges(state) {
            let matched = match edge.predicate() {
                None => true,
                Some(predicate_id) => predicates.matches_at_site::<PREDICATE_SITE_DENSE_MAIN, _>(
                    predicate_id,
                    tokens,
                    index,
                ),
            };
            if !matched {
                continue;
            }
            debug!("Transition: {}→{} ✓", state, edge.next_state);
            on_transition(state, index, edge.next_state as usize);
            next_states.push(ActiveState {
                state: edge.next_state,
                start_token,
            });
        }
    }
}

fn find_matches_internal<S: TokenSequence + ?Sized, A: AssertionLookup, T>(
    output: &OutputBudget<'_>,
    dense: &DenseMachine,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    on_transition: &mut T,
    assertions: &mut A,
) -> Result<Vec<DenseSpan>, MatchResourceError>
where
    T: FnMut(usize, usize, usize),
{
    let assertion_holds = &mut |assertion: &CompiledPositionAssertion, position| {
        assertion_holds_at(assertion, predicates, tokens, assertions, position)
    };
    let start_time = log::log_enabled!(log::Level::Debug).then(std::time::Instant::now);

    // Skip empty token sets
    if tokens.is_empty() {
        return Ok(Vec::new());
    }

    output.check()?;
    let mut sink = MatchSink::with_output(output, tokens.len());

    let mut scratch = ExecScratch::take_for_call(dense);

    trace!(
        "Matching {} tokens: {}",
        tokens.len(),
        (0..tokens.len())
            .map(|index| tokens
                .scalar_key(index, form_key())
                .map_or_default(CompactString::new))
            .collect::<Vec<_>>()
            .join(" | ")
    );

    // One pass over the input: every position injects a fresh match
    // attempt (via the compile-time spawn table) into the same frontier
    // that carries attempts started at earlier positions. Each frontier
    // element keeps its own start_token, so the merged pass emits exactly
    // the per-start-position match set.
    let mut current_states = std::mem::take(&mut scratch.frontier);
    let mut closed_buf = std::mem::take(&mut scratch.frontier_next);
    let mut next_states = std::mem::take(&mut scratch.next_states);
    current_states.clear();
    closed_buf.clear();
    for index in 0..tokens.len() {
        let index_u32 = u32::try_from(index).expect("sentence token count fits u32");
        next_states.clear();

        match &dense.spawn_table {
            spawn::SpawnTable::Empty => {
                current_states.clear();
                continue;
            }
            spawn::SpawnTable::Declined(_) => {
                inject_declined_spawn(
                    dense,
                    index,
                    &mut scratch,
                    assertion_holds,
                    &mut current_states,
                );
                if current_states.is_empty() {
                    continue;
                }
                advance_frontier(
                    dense,
                    predicates,
                    tokens,
                    index,
                    index_u32,
                    &current_states,
                    &mut next_states,
                    on_transition,
                );
            }
            spawn::SpawnTable::Active(table) => {
                if !current_states.is_empty() {
                    if log::log_enabled!(log::Level::Trace) {
                        let token = SequenceToken::new(tokens, index)
                            .expect("matching index is inside the token sequence");
                        trace!(
                            "Processing token[{}]: {:?} with {} carried states",
                            index,
                            token.scalar_key(form_key()).unwrap_or("<no-text>"),
                            current_states.len()
                        );
                    }
                    advance_frontier(
                        dense,
                        predicates,
                        tokens,
                        index,
                        index_u32,
                        &current_states,
                        &mut next_states,
                        on_transition,
                    );
                }
                spawn::inject_active_spawns(
                    table,
                    predicates,
                    tokens,
                    index,
                    &mut next_states,
                    &mut scratch,
                    assertion_holds,
                    on_transition,
                );
            }
        }

        if next_states.is_empty() {
            current_states.clear();
            continue;
        }

        if !next_states.is_sorted_by_key(|seed| seed.start_token) {
            next_states.sort_unstable_by_key(|seed| seed.start_token);
        }

        closed_buf.clear();
        let end_pos = index + 1;
        let mut work = std::mem::take(&mut scratch.closure_work);
        let mut group_start = 0usize;
        while group_start < next_states.len() {
            let start_token = next_states[group_start].start_token;
            let mut group_end = group_start + 1;
            while group_end < next_states.len() && next_states[group_end].start_token == start_token
            {
                group_end += 1;
            }

            if group_end == group_start + 1 {
                let state = next_states[group_start].state as usize;
                match dense.resolve_closure(state) {
                    ResolvedClosure::Inline {
                        final_pattern,
                        consume_state,
                    } => {
                        if let Some(fs_name) = final_pattern {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        if let Some(target) = consume_state {
                            closed_buf.push(ActiveState {
                                state: target,
                                start_token,
                            });
                        }
                        group_start = group_end;
                        continue;
                    }
                    ResolvedClosure::Expanded {
                        finals,
                        consumes,
                        asserts: [],
                    } => {
                        for &fs_name in finals {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        for &target in consumes {
                            closed_buf.push(ActiveState {
                                state: target,
                                start_token,
                            });
                        }
                        group_start = group_end;
                        continue;
                    }
                    _ => {}
                }
            }

            scratch.begin_generation();
            work.clear();
            for &seed in &next_states[group_start..group_end] {
                let state_u32 = seed.state;
                let state = state_u32 as usize;
                if !scratch.mark_visited(state) {
                    continue;
                }
                match dense.resolve_closure(state) {
                    ResolvedClosure::Inline {
                        final_pattern,
                        consume_state,
                    } => {
                        if let Some(fs_name) = final_pattern {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        if let Some(target) = consume_state
                            && (target == state_u32 || scratch.mark_visited(target as usize))
                        {
                            closed_buf.push(ActiveState {
                                state: target,
                                start_token,
                            });
                        }
                    }
                    ResolvedClosure::Expanded {
                        finals,
                        consumes,
                        asserts,
                    } => {
                        for &fs_name in finals {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        for &target in consumes {
                            if target == state_u32 || scratch.mark_visited(target as usize) {
                                closed_buf.push(ActiveState {
                                    state: target,
                                    start_token,
                                });
                            }
                        }
                        for &edge in asserts {
                            if let Some(assertion_index) = edge.assertion_index()
                                && !assertion_holds(
                                    dense.assertion_by_index(assertion_index),
                                    end_pos,
                                )
                            {
                                continue;
                            }
                            let next_state = edge.next_state as usize;
                            if scratch.mark_visited(next_state) {
                                work.push(edge.next_state);
                            }
                        }
                    }
                    ResolvedClosure::Fallback => {
                        work.push(state_u32);
                    }
                }
            }

            let mut cursor = 0usize;
            while cursor < work.len() {
                let state_u32 = work[cursor];
                let state = state_u32 as usize;
                cursor += 1;
                match dense.resolve_closure(state) {
                    ResolvedClosure::Inline {
                        final_pattern,
                        consume_state,
                    } => {
                        if let Some(fs_name) = final_pattern {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        if let Some(target) = consume_state
                            && (target == state_u32 || scratch.mark_visited(target as usize))
                        {
                            closed_buf.push(ActiveState {
                                state: target,
                                start_token,
                            });
                        }
                    }
                    ResolvedClosure::Expanded {
                        finals,
                        consumes,
                        asserts,
                    } => {
                        for &fs_name in finals {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        for &target in consumes {
                            if target == state_u32 || scratch.mark_visited(target as usize) {
                                closed_buf.push(ActiveState {
                                    state: target,
                                    start_token,
                                });
                            }
                        }
                        for &edge in asserts {
                            if let Some(assertion_index) = edge.assertion_index()
                                && !assertion_holds(
                                    dense.assertion_by_index(assertion_index),
                                    end_pos,
                                )
                            {
                                continue;
                            }
                            let next_state = edge.next_state as usize;
                            if scratch.mark_visited(next_state) {
                                work.push(edge.next_state);
                            }
                        }
                    }
                    ResolvedClosure::Fallback => {
                        if let Some(fs_name) = dense.final_pattern(state) {
                            sink.emit(fs_name, start_token as usize, end_pos)?;
                        }
                        if dense.has_consume_edges(state) {
                            closed_buf.push(ActiveState {
                                state: state_u32,
                                start_token,
                            });
                        }
                        for &edge in dense.epsilon_edges(state) {
                            if let Some(assertion_index) = edge.assertion_index()
                                && !assertion_holds(
                                    dense.assertion_by_index(assertion_index),
                                    end_pos,
                                )
                            {
                                continue;
                            }
                            let next_state = edge.next_state as usize;
                            if scratch.mark_visited(next_state) {
                                work.push(edge.next_state);
                            }
                        }
                    }
                }
            }

            group_start = group_end;
        }
        scratch.closure_work = work;

        std::mem::swap(&mut current_states, &mut closed_buf);
    }
    scratch.frontier = current_states;
    scratch.frontier_next = closed_buf;
    scratch.next_states = next_states;

    scratch.recycle();

    let filtered = sink.finish()?;

    if let Some(start_time) = start_time {
        let elapsed = start_time.elapsed();
        if elapsed > std::time::Duration::from_millis(100) {
            debug!(
                "Slow match: {:?} for {} tokens, {} matches",
                elapsed,
                tokens.len(),
                filtered.len()
            );
        }
    }

    debug!("Filtered spans: {filtered:?}");
    Ok(filtered)
}

/// Evaluates the same zero-width assertions as the spawn table's condition mask.
#[inline(always)]
fn assertion_holds_at<S: TokenSequence + ?Sized, A: AssertionLookup>(
    assertion: &CompiledPositionAssertion,
    predicates: &PredicateSession<'_>,
    tokens: &S,
    assertions: &mut A,
    position: usize,
) -> bool {
    match assertion {
        CompiledPositionAssertion::SentenceStart => position == 0,
        CompiledPositionAssertion::SentenceEnd => position == tokens.len(),
        CompiledPositionAssertion::PreviousToken(predicate) => {
            position.checked_sub(1).is_some_and(|previous| {
                predicates.matches_at_nfa_previous_token(*predicate, tokens, previous)
            })
        }
        CompiledPositionAssertion::Lookaround(occurrence) => {
            assertions.holds(*occurrence, position)
        }
    }
}

pub(crate) fn inject_declined_spawn<F: FnMut(&CompiledPositionAssertion, usize) -> bool>(
    dense: &DenseMachine,
    position: usize,
    scratch: &mut ExecScratch,
    assertion_holds: &mut F,
    frontier: &mut Vec<ActiveState>,
) {
    let start_token = u32::try_from(position).expect("sentence token count fits u32");
    if scratch.visited.len() < dense.state_count() {
        scratch.visited.resize(dense.state_count(), 0);
    }
    scratch.begin_generation();
    let mut work = std::mem::take(&mut scratch.closure_work);
    work.clear();
    if scratch.mark_visited(0) {
        if dense.has_consume_edges(0) {
            frontier.push(ActiveState {
                state: 0,
                start_token,
            });
        }
        if !dense.epsilon_edges(0).is_empty() {
            work.push(0);
        }
    }
    let mut cursor = 0usize;
    while cursor < work.len() {
        let state = work[cursor] as usize;
        cursor += 1;
        for &edge in dense.epsilon_edges(state) {
            if let Some(assertion_index) = edge.assertion_index()
                && !assertion_holds(dense.assertion_by_index(assertion_index), position)
            {
                continue;
            }
            let next_state = edge.next_state as usize;
            if !scratch.mark_visited(next_state) {
                continue;
            }
            if dense.has_consume_edges(next_state) {
                frontier.push(ActiveState {
                    state: edge.next_state,
                    start_token,
                });
            }
            if !dense.epsilon_edges(next_state).is_empty() {
                work.push(edge.next_state);
            }
        }
    }
    scratch.closure_work = work;
}

#[cfg(test)]
mod filter_tests {
    use super::DenseSpan;
    use crate::fsm::matcher::dense::PatternIndex;

    fn matched(start: usize, end: usize) -> DenseSpan {
        DenseSpan {
            pattern: PatternIndex::new(0),
            start,
            end,
        }
    }

    fn quadratic_reference(mut matches: Vec<DenseSpan>) -> Vec<DenseSpan> {
        matches.sort_by(|left, right| {
            let left_len = left.end - left.start;
            let right_len = right.end - right.start;
            right_len
                .cmp(&left_len)
                .then_with(|| left.start.cmp(&right.start))
        });

        let mut filtered = Vec::new();
        for candidate in matches {
            let contained = filtered.iter().any(|previous: &DenseSpan| {
                (previous.start == candidate.start && previous.end >= candidate.end)
                    || (previous.start < candidate.start && previous.end > candidate.end)
            });
            if !contained {
                filtered.push(candidate);
            }
        }
        filtered.sort_by_key(|matched| matched.start);
        filtered
    }

    #[test]
    fn interval_sweep_preserves_the_quadratic_filter_contract() {
        let candidates = (0..5)
            .flat_map(|start| ((start + 1)..=5).map(move |end| matched(start, end)))
            .collect::<Vec<_>>();

        for subset in 0..(1usize << candidates.len()) {
            let mut input = candidates
                .iter()
                .enumerate()
                .filter(|(index, _)| subset & (1 << index) != 0)
                .map(|(_, candidate)| *candidate)
                .collect::<Vec<_>>();
            let expected = quadratic_reference(input.clone());
            input.sort_unstable_by_key(|span| span.end);
            for sentence_len in [8, 512] {
                let budget = super::OutputBudget::default();
                let mut sink = super::MatchSink::with_output(&budget, sentence_len);
                for span in &input {
                    sink.emit(span.pattern, span.start, span.end).unwrap();
                }
                assert_eq!(
                    sink.finish().unwrap(),
                    expected,
                    "subset {subset:#x}, sentence length {sentence_len}"
                );
            }
        }
    }

    #[test]
    fn pure_epsilon_closure_matches_fallback_bfs() {
        use crate::fsm::matcher::predicate::PredicateSession;
        use crate::fsm::{CompileLimits, PatternSource, compile_catalog};
        use crate::token_match::{TokenAttributeIndex, TokenInfo};

        let source = "\
            fragment F := ([text=a] | [text=b]) [text=c]?.
            pattern seq := @F [text=d]+.
            pattern opt := [text=a] ([text=b] | [text=c])* [text=c]? [text=d].
            pattern end_anchor := [text=a] [text=b]? $.
            pattern prev_mid := [text=a] preceded_by([text=a]) [text=b].
            pattern multi := [text=a] ([text=b] | [text=b] [text=c]).
            pattern nested := (([text=a]+ | [text=b]+) [text=c]?)+.
        ";
        let compiled = compile_catalog(
            PatternSource::named("closure-diff.lx", source),
            CompileLimits::default(),
        )
        .unwrap();
        let predicates = compiled.matcher.predicates_for_test().clone();
        let dense = compiled.matcher.dense_for_test().clone();
        let mut fallback = dense.clone();
        fallback.force_closure_fallback_for_test();

        let orths = ["a", "b", "c", "d", "x"];
        let mut seed = 0x1234_5678_9abc_def0_u64;
        let mut next_u = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize
        };
        let mut total_matches = 0usize;
        for _ in 0..300 {
            let len = next_u() % 14;
            let tokens: Vec<TokenInfo> = (0..len)
                .map(|_| {
                    let mut t = TokenInfo::default();
                    t.set(
                        TokenAttributeIndex::Orth,
                        orths[next_u() % orths.len()].into(),
                    );
                    t
                })
                .collect();
            let s1 = PredicateSession::new_unmemoized(&predicates);
            let (expected_matches, mut expected_t) =
                super::find_matches_with_transitions_dense(&fallback, &s1, &tokens);
            drop(s1);
            let s2 = PredicateSession::new_unmemoized(&predicates);
            let (actual_matches, mut actual_t) =
                super::find_matches_with_transitions_dense(&dense, &s2, &tokens);
            assert_eq!(actual_matches, expected_matches, "tokens: {tokens:?}");
            expected_t.sort_unstable();
            actual_t.sort_unstable();
            assert_eq!(actual_t, expected_t, "tokens: {tokens:?}");
            total_matches += actual_matches.len();
        }
        assert!(total_matches > 200, "vacuous test: {total_matches}");
    }
}
