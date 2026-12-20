use compact_str::CompactString;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SentenceResource {
    #[error("candidate work steps")]
    CandidateSteps,
    #[error("candidate allocation bytes")]
    CandidateBytes,
    #[error("value binding work steps")]
    ValueSteps,
    #[error("value binding allocation bytes")]
    ValueBytes,
    #[error("interpretation work steps")]
    InterpretationSteps,
    #[error("interpretation allocation bytes")]
    InterpretationBytes,
    #[error("graph work steps")]
    GraphSteps,
    #[error("estimated graph assignment allocation bytes")]
    GraphBytes,
    #[error("graph assignments")]
    GraphAssignments,
    #[error("graph relation depth")]
    GraphDepth,
}

/// Matching stopped during replay, on cancellation, or at a sentence work or memory limit.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum MatchResourceError {
    #[error(
        "Could not reconstruct the analytical roles of an accepted span in pattern `{pattern}`."
    )]
    InterpretationReplay { pattern: CompactString },
    #[error("Matching was cancelled.")]
    Cancelled,
    #[error("Pattern `{pattern}` exceeded the {resource} budget for {which} (limit {limit}). {remedy}", which = sentence_phrase(*.sentence), remedy = resource_remedy(.resource))]
    Sentence {
        pattern: CompactString,
        resource: SentenceResource,
        limit: usize,
        /// The sentence in the caller's numbering: the index within the
        /// batch for [`BoundSentenceMatcher`](crate::fsm::BoundSentenceMatcher),
        /// the corpus sentence ordinal for an execution run, and absent for
        /// a single-sentence call.
        sentence: Option<u64>,
    },
    #[error(
        "Matching this batch would exceed the estimated memory budget for results ({limit} bytes)."
    )]
    BatchOutput { limit: usize },
}

impl MatchResourceError {
    /// Records `sentence` on a per-sentence limit error; other errors are unchanged.
    #[must_use]
    pub fn in_sentence(mut self, number: u64) -> Self {
        if let Self::Sentence { sentence, .. } = &mut self {
            *sentence = Some(number);
        }
        self
    }
}

fn sentence_phrase(sentence: Option<u64>) -> String {
    sentence.map_or_else(
        || "one sentence".into(),
        |ordinal| format!("the sentence with ordinal {ordinal}"),
    )
}

fn resource_remedy(resource: &SentenceResource) -> &'static str {
    use SentenceResource::*;
    match resource {
        GraphDepth => "Reduce the number of graph relation clauses in this pattern.",
        ValueBytes | ValueSteps | CandidateBytes | CandidateSteps => {
            "Narrow the token predicates or reduce the repetition bounds."
        }
        InterpretationBytes | InterpretationSteps => {
            "Narrow the interpreted alternatives or reduce repeated role occurrences."
        }
        GraphAssignments | GraphSteps | GraphBytes => {
            "Narrow the token or graph predicates, or add an ordering constraint between graph binders."
        }
    }
}

const MAX_ASSIGNMENTS: usize = 1 << 24;
const MAX_SENTENCE_WORK: usize = 4_000_000_000;
const CANCELLATION_POLL_STEPS: usize = 1 << 16;
const MAX_ALLOCATION_BYTES: usize = 2 << 30;
const BATCH_OUTPUT_BYTES: usize = 64 << 20;
const SENTENCE_OUTPUT_BYTES: usize = 2 << 30;

/// Estimated result bytes that one matcher call over `sentences` sentences may allocate.
/// A batch that exceeds its limit is split by the caller; one sentence cannot be split.
fn output_limit(sentences: usize) -> usize {
    crate::test_scale::ScaleKnob::MatchOutputBytes.or(if sentences == 1 {
        SENTENCE_OUTPUT_BYTES
    } else {
        BATCH_OUTPUT_BYTES
    })
}
pub(super) const MAX_RELATION_DEPTH: usize = 128;

pub(crate) struct MatchBudget<'a> {
    assignments: usize,
    assignment_limit: usize,
    steps: usize,
    step_limit: usize,
    bytes: usize,
    byte_limit: usize,
    pub(super) output: &'a OutputBudget<'a>,
}

impl<'a> MatchBudget<'a> {
    pub(crate) fn with_output(output: &'a OutputBudget<'a>) -> Self {
        use crate::test_scale::ScaleKnob;
        let assignment_limit = ScaleKnob::SentenceGraphAssignments.or(MAX_ASSIGNMENTS);
        let step_limit = ScaleKnob::SentenceWorkSteps.or(MAX_SENTENCE_WORK);
        let byte_limit = ScaleKnob::SentenceSearchBytes.or(MAX_ALLOCATION_BYTES);
        Self {
            assignments: assignment_limit,
            assignment_limit,
            steps: step_limit,
            step_limit,
            bytes: byte_limit,
            byte_limit,
            output,
        }
    }

    fn charge(
        remaining: &mut usize,
        amount: usize,
        pattern: &str,
        resource: SentenceResource,
        limit: usize,
    ) -> Result<(), MatchResourceError> {
        *remaining = remaining
            .checked_sub(amount)
            .ok_or_else(|| MatchResourceError::Sentence {
                pattern: pattern.into(),
                resource,
                limit,
                sentence: None,
            })?;
        Ok(())
    }

    fn charge_search(
        &mut self,
        pattern: &str,
        steps: usize,
        bytes: usize,
        work: SentenceResource,
        allocation: SentenceResource,
    ) -> Result<(), MatchResourceError> {
        self.output.check()?;
        Self::charge(&mut self.steps, steps, pattern, work, self.step_limit)?;
        Self::charge(&mut self.bytes, bytes, pattern, allocation, self.byte_limit)
    }

    pub(super) fn interpretation(
        &mut self,
        pattern: &str,
        steps: usize,
        bytes: usize,
    ) -> Result<(), MatchResourceError> {
        self.charge_search(
            pattern,
            steps,
            bytes,
            SentenceResource::InterpretationSteps,
            SentenceResource::InterpretationBytes,
        )
    }

    #[inline]
    pub(super) fn candidate_search(
        &mut self,
        pattern: &str,
        steps: usize,
        bytes: usize,
    ) -> Result<(), MatchResourceError> {
        // A search checks cancellation at entry and exit. Poll again when
        // crossing a 256-step boundary, including batched token probes.
        if steps <= self.steps % 256 && bytes <= self.bytes {
            self.steps -= steps;
            self.bytes -= bytes;
            return Ok(());
        }
        self.charge_search(
            pattern,
            steps,
            bytes,
            SentenceResource::CandidateSteps,
            SentenceResource::CandidateBytes,
        )
    }

    pub(super) fn value_search(
        &mut self,
        pattern: &str,
        steps: usize,
        bytes: usize,
    ) -> Result<(), MatchResourceError> {
        self.charge_search(
            pattern,
            steps,
            bytes,
            SentenceResource::ValueSteps,
            SentenceResource::ValueBytes,
        )
    }

    pub(crate) fn step(&mut self, pattern: &str) -> Result<(), MatchResourceError> {
        self.work(pattern, 1)
    }

    pub(crate) fn work(&mut self, pattern: &str, steps: usize) -> Result<(), MatchResourceError> {
        if steps > self.steps % CANCELLATION_POLL_STEPS {
            self.output.check()?;
        }
        Self::charge(
            &mut self.steps,
            steps,
            pattern,
            SentenceResource::GraphSteps,
            self.step_limit,
        )
    }

    pub(crate) fn allocate(
        &mut self,
        pattern: &str,
        bytes: usize,
    ) -> Result<(), MatchResourceError> {
        Self::charge(
            &mut self.bytes,
            bytes,
            pattern,
            SentenceResource::GraphBytes,
            self.byte_limit,
        )
    }

    pub(crate) fn assignment(
        &mut self,
        pattern: &str,
        bytes: usize,
    ) -> Result<(), MatchResourceError> {
        Self::charge(
            &mut self.assignments,
            1,
            pattern,
            SentenceResource::GraphAssignments,
            self.assignment_limit,
        )?;
        self.allocate(pattern, bytes)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MatchPublicationError {
    #[error(transparent)]
    Resource(#[from] MatchResourceError),
    #[error(transparent)]
    Policy(#[from] crate::fsm::policy::AnchorResolutionError),
}

#[derive(Debug, thiserror::Error)]
pub enum EnhancedMatchError {
    #[error(transparent)]
    Resource(#[from] MatchResourceError),
    #[error(transparent)]
    Graph(#[from] crate::fsm::EnhancedGraphExecutionError),
}

const OUTPUT_LEASE_BYTES: usize = 64 * 1024;
const OUTPUT_LEASE_THRESHOLD: usize = 1024 * 1024;

#[repr(align(64))]
struct AlignedAtomicUsize(std::sync::atomic::AtomicUsize);

/// Match workers reserve output bytes against one budget per batch.
pub(crate) struct SharedOutputBudget {
    cancel: Option<crate::execution::CancellationFlag>,
    exhausted: std::sync::atomic::AtomicBool,
    limit: usize,
    remaining: AlignedAtomicUsize,
}

impl Default for SharedOutputBudget {
    fn default() -> Self {
        Self::for_sentences(usize::MAX)
    }
}

impl SharedOutputBudget {
    pub(crate) fn for_sentences(sentences: usize) -> Self {
        Self::new(output_limit(sentences))
    }

    pub(crate) fn new(limit: usize) -> Self {
        Self {
            cancel: None,
            exhausted: std::sync::atomic::AtomicBool::new(false),
            limit,
            remaining: AlignedAtomicUsize(std::sync::atomic::AtomicUsize::new(limit)),
        }
    }

    pub(crate) fn with_cancellation(
        mut self,
        cancel: Option<&crate::execution::CancellationFlag>,
    ) -> Self {
        self.cancel = cancel.cloned();
        self
    }

    fn fail(&self) -> MatchResourceError {
        self.exhausted
            .store(true, std::sync::atomic::Ordering::Relaxed);
        MatchResourceError::BatchOutput { limit: self.limit }
    }

    #[cfg(test)]
    pub(super) fn allocated_bytes(&self) -> usize {
        self.limit - self.remaining.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn check(&self) -> Result<(), MatchResourceError> {
        if self
            .cancel
            .as_ref()
            .is_some_and(crate::execution::CancellationFlag::is_cancelled)
        {
            Err(MatchResourceError::Cancelled)
        } else if self.exhausted.load(std::sync::atomic::Ordering::Relaxed) {
            Err(self.fail())
        } else {
            Ok(())
        }
    }

    pub(crate) fn reserve_exact(&self, bytes: usize) -> Result<(), MatchResourceError> {
        self.check()?;
        if bytes == 0 {
            return Ok(());
        }
        self.remaining
            .0
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |remaining| remaining.checked_sub(bytes),
            )
            .map(|_| ())
            .map_err(|_| self.fail())
    }

    pub(crate) fn reserve_buffer<T>(&self, capacity: usize) -> Result<(), MatchResourceError> {
        self.reserve_exact(
            capacity
                .checked_mul(std::mem::size_of::<T>())
                .ok_or_else(|| self.fail())?,
        )
    }

    fn refill(&self, min_bytes: usize) -> Result<usize, MatchResourceError> {
        let mut granted = 0usize;
        self.remaining
            .0
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |remaining| {
                    let target = if remaining >= OUTPUT_LEASE_THRESHOLD {
                        min_bytes.max(OUTPUT_LEASE_BYTES).min(remaining)
                    } else {
                        min_bytes
                    };
                    let next = remaining.checked_sub(target)?;
                    granted = target;
                    Some(next)
                },
            )
            .map(|_| granted)
            .map_err(|_| self.fail())
    }

    fn return_unused(&self, bytes: usize) {
        if bytes > 0 {
            self.remaining
                .0
                .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub(crate) fn lease(&self) -> OutputBudget<'_> {
        OutputBudget {
            backing: OutputBudgetBacking::Leased(self),
            local_remaining: std::cell::Cell::new(0),
        }
    }
}

enum OutputBudgetBacking<'a> {
    Standalone {
        cancel: Option<crate::execution::CancellationFlag>,
        exhausted: std::cell::Cell<bool>,
        limit: usize,
    },
    Leased(&'a SharedOutputBudget),
}

/// Cumulative estimated result allocation for one batch or worker chunk;
/// charges are not released during matching, while unused leased headroom is
/// returned to [`SharedOutputBudget`] when the worker lease drops.
pub(crate) struct OutputBudget<'a> {
    backing: OutputBudgetBacking<'a>,
    local_remaining: std::cell::Cell<usize>,
}

impl Default for OutputBudget<'static> {
    fn default() -> Self {
        Self::new(output_limit(usize::MAX))
    }
}

impl OutputBudget<'static> {
    pub(crate) fn for_single_sentence() -> Self {
        Self::new(output_limit(1))
    }

    pub(crate) fn new(limit: usize) -> Self {
        Self {
            backing: OutputBudgetBacking::Standalone {
                cancel: None,
                exhausted: std::cell::Cell::new(false),
                limit,
            },
            local_remaining: std::cell::Cell::new(limit),
        }
    }

    pub(crate) fn with_cancellation(
        mut self,
        cancel: Option<&crate::execution::CancellationFlag>,
    ) -> Self {
        if let OutputBudgetBacking::Standalone { cancel: slot, .. } = &mut self.backing {
            *slot = cancel.cloned();
        }
        self
    }
}

impl OutputBudget<'_> {
    fn fail(&self) -> MatchResourceError {
        match &self.backing {
            OutputBudgetBacking::Standalone {
                exhausted, limit, ..
            } => {
                exhausted.set(true);
                MatchResourceError::BatchOutput { limit: *limit }
            }
            OutputBudgetBacking::Leased(shared) => shared.fail(),
        }
    }

    #[cfg(test)]
    pub(super) fn allocated_bytes(&self) -> usize {
        match &self.backing {
            OutputBudgetBacking::Standalone { limit, .. } => limit - self.local_remaining.get(),
            OutputBudgetBacking::Leased(shared) => shared
                .allocated_bytes()
                .saturating_sub(self.local_remaining.get()),
        }
    }

    pub(crate) fn check(&self) -> Result<(), MatchResourceError> {
        match &self.backing {
            OutputBudgetBacking::Standalone {
                cancel, exhausted, ..
            } => {
                if cancel
                    .as_ref()
                    .is_some_and(crate::execution::CancellationFlag::is_cancelled)
                {
                    Err(MatchResourceError::Cancelled)
                } else if exhausted.get() {
                    Err(self.fail())
                } else {
                    Ok(())
                }
            }
            OutputBudgetBacking::Leased(shared) => shared.check(),
        }
    }

    pub(crate) fn reserve(&self, bytes: usize) -> Result<(), MatchResourceError> {
        self.check()?;
        if bytes == 0 {
            return Ok(());
        }
        let local = self.local_remaining.get();
        if let Some(next) = local.checked_sub(bytes) {
            self.local_remaining.set(next);
            return Ok(());
        }
        match &self.backing {
            OutputBudgetBacking::Standalone { .. } => Err(self.fail()),
            OutputBudgetBacking::Leased(shared) => {
                let shortfall = bytes - local;
                let granted = shared.refill(shortfall)?;
                self.local_remaining.set(granted - shortfall);
                Ok(())
            }
        }
    }

    pub(crate) fn reserve_buffer<T>(&self, capacity: usize) -> Result<(), MatchResourceError> {
        self.reserve(
            capacity
                .checked_mul(std::mem::size_of::<T>())
                .ok_or_else(|| self.fail())?,
        )
    }

    pub(crate) fn reserve_vec<T>(
        &self,
        values: &mut Vec<T>,
        additional: usize,
    ) -> Result<(), MatchResourceError> {
        let needed = values
            .len()
            .checked_add(additional)
            .ok_or_else(|| self.fail())?;
        if needed > values.capacity() {
            let capacity = needed.max(values.capacity().saturating_mul(2)).max(4);
            self.reserve_buffer::<T>(capacity)?;
            values.reserve_exact(capacity - values.len());
        }
        Ok(())
    }
}

impl Drop for OutputBudget<'_> {
    fn drop(&mut self) {
        if let OutputBudgetBacking::Leased(shared) = self.backing {
            shared.return_unused(self.local_remaining.get());
        }
    }
}

pub(crate) fn compact_heap_bytes(value: &CompactString) -> usize {
    if value.is_heap_allocated() {
        value.capacity()
    } else {
        0
    }
}

impl crate::fsm::Interpretation {
    /// Owned bytes charged to matcher output and retained result buffers, including the record itself.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        use super::program::btree_storage_bytes;
        use crate::fsm::AnalyticalValue;
        fn value_bytes(value: &AnalyticalValue) -> usize {
            match value {
                AnalyticalValue::String(text) => compact_heap_bytes(text),
                AnalyticalValue::Boolean(_) | AnalyticalValue::Integer(_) => 0,
            }
        }
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(std::mem::size_of_val(self.roles.as_ref()))
            .saturating_add(
                btree_storage_bytes::<CompactString, Box<[AnalyticalValue]>>(
                    self.classification.len(),
                ),
            );
        for role in &self.roles {
            bytes = bytes
                .saturating_add(compact_heap_bytes(&role.role))
                .saturating_add(btree_storage_bytes::<CompactString, AnalyticalValue>(
                    role.labels.len(),
                ));
            for (key, value) in &role.labels {
                bytes = bytes
                    .saturating_add(compact_heap_bytes(key))
                    .saturating_add(value_bytes(value));
            }
        }
        for (key, values) in &self.classification {
            bytes = bytes
                .saturating_add(compact_heap_bytes(key))
                .saturating_add(std::mem::size_of_val(values.as_ref()));
            for value in values {
                bytes = bytes.saturating_add(value_bytes(value));
            }
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_limit_prevents_vector_allocation() {
        let budget = OutputBudget::new(1);
        let mut values = Vec::<crate::fsm::Match>::new();
        assert!(matches!(
            budget.reserve_vec(&mut values, 1),
            Err(MatchResourceError::BatchOutput { limit: 1 })
        ));
        assert_eq!(values.capacity(), 0);
        assert_eq!(budget.allocated_bytes(), 0);
    }

    #[test]
    fn output_budget_check_and_reserve_observe_cancellation() {
        let cancel = crate::execution::CancellationFlag::new();
        let budget = OutputBudget::new(1024).with_cancellation(Some(&cancel));
        assert_eq!(budget.check(), Ok(()));
        assert_eq!(budget.reserve(8), Ok(()));
        assert_eq!(budget.allocated_bytes(), 8);

        cancel.cancel();
        assert_eq!(budget.check(), Err(MatchResourceError::Cancelled));
        assert_eq!(budget.reserve(8), Err(MatchResourceError::Cancelled));
        assert_eq!(budget.allocated_bytes(), 8);
    }

    #[test]
    fn shared_output_budget_leases_chunk_and_returns_unused_credit_on_drop() {
        let shared = SharedOutputBudget::new(2 * 1024 * 1024);
        {
            let lease = shared.lease();
            assert_eq!(lease.reserve(128), Ok(()));
            assert_eq!(shared.allocated_bytes(), OUTPUT_LEASE_BYTES);
            assert_eq!(lease.allocated_bytes(), 128);
            assert_eq!(lease.reserve(256), Ok(()));
            assert_eq!(shared.allocated_bytes(), OUTPUT_LEASE_BYTES);
            assert_eq!(lease.allocated_bytes(), 384);
        }
        assert_eq!(shared.allocated_bytes(), 384);
    }

    #[test]
    fn shared_output_budget_uses_exact_grants_near_limit() {
        let shared = SharedOutputBudget::new(512);
        let first = shared.lease();
        let second = shared.lease();
        assert_eq!(first.reserve(256), Ok(()));
        assert_eq!(second.reserve(256), Ok(()));
        assert!(matches!(
            first.reserve(1),
            Err(MatchResourceError::BatchOutput { limit: 512 })
        ));
    }
}
