//! The publication seam where declared result policy is applied.
//!
//! Policy is a property of *publication*, not of matching, so it is applied
//! here — decorating a [`MatchSink`] — rather than inside the matcher. The
//! canonical match stream is this decorator's input and never its output, so
//! policy cannot change which sentences match or alter the raw stream.

use std::borrow::Cow;

use rayon::prelude::*;

use super::runner::publish_ordered;

use crate::execution::{
    CancellationFlag, ExecutionError, ExecutionReport, MatchSink, SentenceLocation, SinkControl,
};
use crate::fsm::AnchorEvaluator;
use crate::fsm::BoundCatalog;
use crate::fsm::BoundExecutionError;
use crate::fsm::MatchResourceError;
use crate::fsm::ProgramStats;
use crate::fsm::PublishedRecord;
use crate::fsm::matcher::resource::{OutputBudget, SharedOutputBudget};
use crate::fsm::policy::{CatalogPolicy, PolicyStats, publish_candidates, strip_hidden};
use crate::fsm::policy_trace::PolicyTrace;
use crate::fsm::types::Match;
use crate::token_match::{BoundTokenSentence, TokenSequence};

/// Applies a catalog's declared result policy to everything an inner sink
/// receives.
///
/// Two modes, and *both* strip synthesized emitter records. There is no mode in
/// which a `__policy__` record reaches a published stream: they are evidence
/// the engine reads, and a raw view that leaked them would be reporting
/// definitions no researcher wrote.
///
/// The lifetime is the compiled catalog's, borrowed for the anchor pre-pass
///. Every constructor demands one: a sink that could be built without
/// saying where anchor positions come from would be a sink that could be
/// wired against the wrong catalog's, and the anchor is what decides admission.
pub struct PolicySink<'a, S> {
    inner: S,
    policy: SentencePolicy<'a>,
    stats: PolicyStats,
    /// Per-operation counters for the declared policy program, accumulated
    /// across every sentence this sink sees.
    ///
    /// Owned here rather than per sentence because that is the whole point of
    /// the shape: one slot per authored operation, whatever the corpus size.
    program_stats: ProgramStats,
    /// The per-record explanation trace. `None` unless the caller selected
    /// tracing, so the engine's tracing branch is not executed.
    trace: Option<PolicyTrace>,
}

/// A caller's choice at the publication seam.
///
/// Two-valued and non-defaulted: callers must select [`PolicySelection::Apply`]
/// or [`PolicySelection::Raw`] explicitly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicySelection {
    /// Publish post-policy records — the default on every execution surface.
    Apply,
    /// Publish the raw canonical stream (`--raw-matches`), synthesized evidence
    /// still stripped.
    Raw,
}

/// Selects policy application and optional policy diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Publication {
    selection: PolicySelection,
    trace_capacity: Option<usize>,
    policy_drops: bool,
}

impl Publication {
    /// Collects explanations for at most `capacity` records evaluated by the policy.
    ///
    /// Accepted on a raw selection and collects nothing there; see
    /// [`PolicySink::with_trace`].
    #[must_use]
    pub fn with_trace(mut self, capacity: usize) -> Self {
        self.trace_capacity = Some(capacity);
        self
    }

    /// Counts corpus-wide policy drops when publication policy is applied.
    #[must_use]
    pub fn with_policy_drops(mut self, enabled: bool) -> Self {
        self.policy_drops = enabled && self.selection == PolicySelection::Apply;
        self
    }

    pub(super) fn counts_policy_drops(&self) -> bool {
        self.policy_drops
    }

    /// Which stream to publish.
    #[must_use]
    pub fn selection(&self) -> PolicySelection {
        self.selection
    }

    /// How many records to explain, or `None` when tracing is not selected.
    #[must_use]
    pub fn trace_capacity(&self) -> Option<usize> {
        self.trace_capacity
    }
}

impl From<PolicySelection> for Publication {
    fn from(selection: PolicySelection) -> Self {
        Self {
            selection,
            trace_capacity: None,
            policy_drops: false,
        }
    }
}

enum SentencePolicy<'a> {
    Apply(RecordPolicy<'a>),
    Raw(CatalogPolicy),
    Passthrough,
}

impl<'a> SentencePolicy<'a> {
    fn new(
        policy: CatalogPolicy,
        anchors: AnchorEvaluator<'a>,
        selection: PolicySelection,
    ) -> Self {
        if selection == PolicySelection::Apply && policy.declared() {
            Self::Apply(RecordPolicy {
                catalog: policy,
                anchors,
            })
        } else if policy.has_selection()
            || (selection == PolicySelection::Raw && !policy.hidden().is_empty())
        {
            Self::Raw(policy)
        } else {
            Self::Passthrough
        }
    }
}

struct RecordPolicy<'a> {
    catalog: CatalogPolicy,
    anchors: AnchorEvaluator<'a>,
}

impl RecordPolicy<'_> {
    fn evaluate<S: TokenSequence + ?Sized>(
        &self,
        sentence: &S,
        matches: Cow<'_, [Match]>,
        stats: &mut PolicyStats,
        program: &mut ProgramStats,
        trace: Option<(&mut PolicyTrace, &SentenceLocation)>,
    ) -> Result<Vec<PublishedRecord>, ExecutionError> {
        let anchors = self.anchors.positions(sentence);
        let trace = trace.map(|(trace, location)| {
            trace.begin_sentence(&format!(
                "{}:{}",
                location.source_name, location.document_sentence_ordinal
            ));
            trace
        });
        publish_candidates(
            &self.catalog,
            matches,
            sentence,
            &anchors,
            stats,
            program,
            trace,
        )
        .map_err(ExecutionError::PolicyAnchor)
    }
}

impl<'a, S: MatchSink> PolicySink<'a, S> {
    /// Applies publication policy; `anchors` must come from the same compiled catalog as `policy`, or pushes fail with `ExecutionError::PolicyAnchor`.
    pub fn new(inner: S, policy: CatalogPolicy, anchors: AnchorEvaluator<'a>) -> Self {
        Self::with_selection(inner, policy, anchors, PolicySelection::Apply)
    }

    /// Publishes the canonical stream, applying no policy (`--raw-matches`).
    ///
    /// Synthesized records are still stripped, so raw output equals exactly
    /// what the catalog's own definitions matched. A catalog that synthesized
    /// nothing has nothing to strip and forwards untouched — which is why this
    /// is also always safe to install, rather than something the caller has to
    /// remember to install only when `hidden` is non-empty.
    ///
    /// Raw publication never evaluates the catalog's anchors.
    pub fn raw(inner: S, policy: CatalogPolicy, anchors: AnchorEvaluator<'a>) -> Self {
        Self::with_selection(inner, policy, anchors, PolicySelection::Raw)
    }

    /// Selects publication once for the run, with independent statistics per sink.
    pub fn with_selection(
        inner: S,
        policy: CatalogPolicy,
        anchors: AnchorEvaluator<'a>,
        selection: PolicySelection,
    ) -> Self {
        let program_stats = ProgramStats::for_program(policy.program());
        Self {
            inner,
            policy: SentencePolicy::new(policy, anchors, selection),
            stats: PolicyStats::default(),
            program_stats,
            trace: None,
        }
    }

    /// What policy has suppressed or dropped so far.
    ///
    /// Always zero in raw mode: stripping a synthetic is not a suppression, it
    /// is the absence of a record that was never publishable.
    pub fn stats(&self) -> PolicyStats {
        self.stats
    }

    /// What each policy-program statement did, in authored order.
    ///
    /// Borrowed rather than copied, unlike [`Self::stats`]: this is one entry
    /// per authored operation and a catalog may declare many. Empty when the
    /// catalog declares no `policy` block.
    pub fn program_stats(&self) -> &ProgramStats {
        &self.program_stats
    }

    /// Collects at most `capacity` trace records; raw mode collects none.
    #[must_use]
    pub fn with_trace(mut self, capacity: usize) -> Self {
        self.trace = Some(PolicyTrace::with_capacity(capacity));
        self
    }

    pub(super) fn enable_policy_drops(&mut self) {
        self.program_stats.enable_drop_counts();
    }

    /// The explanation trace, if one was requested.
    pub fn trace(&self) -> Option<&PolicyTrace> {
        self.trace.as_ref()
    }

    /// The accumulated per-statement counters and explanation trace, by move.
    ///
    /// [`Self::program_stats`] and [`Self::trace`] borrow, which is right for a
    /// caller inspecting a live sink. A run's teardown holds the last reference
    /// and is about to drop the sink, so it wants both handed on rather than
    /// cloned out of something being discarded. One method rather than two
    /// because each would consume the sink and the teardown wants both.
    pub fn into_reporting(self) -> (ProgramStats, Option<PolicyTrace>) {
        (self.program_stats, self.trace)
    }

    /// Whether this sink publishes the raw canonical stream.
    ///
    /// True for `--raw-matches` over a catalog that synthesized emitters. A
    /// catalog with nothing to strip reports `false`, because there is no
    /// observable difference between raw and applied for it.
    pub fn is_raw(&self) -> bool {
        matches!(self.policy, SentencePolicy::Raw(_))
    }

    /// The decorated sink, for run facts it owns.
    pub fn inner(&self) -> &S {
        &self.inner
    }

    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: MatchSink> MatchSink for PolicySink<'_, S> {
    type Error = ExecutionError;

    fn counts_token_windows(&self) -> bool {
        matches!(&self.policy, SentencePolicy::Apply(records) if !records.catalog.has_selection())
            && self.trace.is_none()
            && self.inner.counts_token_windows()
    }

    fn push_windows<V: TokenSequence + Sync>(
        &mut self,
        pool: &rayon::ThreadPool,
        locations: &[SentenceLocation],
        sentences: &[V],
        cancel: &CancellationFlag,
    ) -> Result<(Vec<SinkControl>, bool), ExecutionError> {
        self.inner.push_windows(pool, locations, sentences, cancel)
    }

    /// Publishes one sentence's records after policy.
    ///
    /// `sentence.len()` is the sentence's true token count — a projected source
    /// narrows which *attributes* each token carries and never how many tokens
    /// there are — so `terminal` admission is measured against the real
    /// sentence end. The same fact is what makes the anchor pre-pass sound
    /// here: it runs the `exclude` automaton over `sentence`, and a truncated
    /// one would move the anchor.
    ///
    /// The inner sink's [`SinkControl`] passes through unchanged, so its
    /// `records_emitted` — in either variant — counts **published** records,
    /// not raw ones. That is the intended reading for a limit (a researcher
    /// asking for 10 results wants 10 published results) and the honest one
    /// for accounting (a run reports what reached a consumer). It stays within
    /// the runner's validation, which checks the count against the *raw* slice
    /// this decorator was handed, because policy only ever removes records:
    /// published are never more numerous than raw.
    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        match &self.policy {
            SentencePolicy::Passthrough => self.inner.push(location, sentence, matches),
            SentencePolicy::Raw(policy) => {
                self.inner
                    .push(location, sentence, &strip_hidden(policy, matches))
            }
            SentencePolicy::Apply(policy) => {
                let records = policy.evaluate(
                    sentence,
                    Cow::Borrowed(matches),
                    &mut self.stats,
                    &mut self.program_stats,
                    self.trace.as_mut().map(|trace| (trace, location)),
                )?;
                self.inner.push_records(location, sentence, records)
            }
        }
        .map_err(Into::into)
    }

    fn push_partition<V: TokenSequence + Sync>(
        &mut self,
        pool: &rayon::ThreadPool,
        locations: &[SentenceLocation],
        sentences: &[V],
        found: &[Vec<Match>],
        cancel: &CancellationFlag,
    ) -> Result<(Vec<SinkControl>, bool), ExecutionError> {
        let policy = match &self.policy {
            SentencePolicy::Passthrough => {
                return self
                    .inner
                    .push_partition(pool, locations, sentences, found, cancel)
                    .map_err(Into::into);
            }
            SentencePolicy::Apply(policy)
                if self.trace.is_none()
                    && !self.program_stats.counts_drops()
                    && self.inner.wants_parallel_records_partition() =>
            {
                policy
            }
            _ => {
                return publish_ordered(
                    locations.iter().zip(sentences).zip(found),
                    cancel,
                    |((location, sentence), matches)| self.push(location, sentence, matches),
                );
            }
        };

        struct AppliedSentence {
            records: Vec<crate::fsm::PublishedRecord>,
            stats: PolicyStats,
            program_stats: ProgramStats,
        }

        // Bounded fan-out: at most PARTITION_PUBLICATION_WIDTH concurrent
        // tasks, however wide the shared pool is.
        let chunk = sentences
            .len()
            .div_ceil(super::runner::PARTITION_PUBLICATION_WIDTH)
            .max(1);
        let applied = pool.install(|| {
            sentences
                .par_chunks(chunk)
                .zip(found.par_chunks(chunk))
                .map(|(sentences, found)| {
                    sentences
                        .iter()
                        .zip(found)
                        .map(|(sentence, matches)| {
                            let mut stats = PolicyStats::default();
                            let mut program_stats =
                                ProgramStats::for_program(policy.catalog.program());
                            let records = policy.evaluate(
                                sentence,
                                Cow::Borrowed(matches),
                                &mut stats,
                                &mut program_stats,
                                None,
                            )?;
                            Ok(AppliedSentence {
                                records,
                                stats,
                                program_stats,
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        });

        // Preserve the serial seam's first-error rule. Speculative work after
        // this point is discarded and contributes neither counters nor output.
        let mut successful = Vec::new();
        let mut first_error = None;
        for result in applied.into_iter().flatten() {
            match result {
                Ok(sentence) if first_error.is_none() => successful.push(sentence),
                Ok(_) => {}
                Err(error) if first_error.is_none() => first_error = Some(error),
                Err(_) => {}
            }
        }

        let records = successful
            .iter_mut()
            .map(|sentence| std::mem::take(&mut sentence.records))
            .collect();
        let prefix_len = successful.len();
        let (controls, cancelled) = self
            .inner
            .push_records_partition(
                pool,
                &locations[..prefix_len],
                &sentences[..prefix_len],
                records,
                cancel,
            )
            .map_err(Into::<ExecutionError>::into)?;
        for sentence in successful.into_iter().take(controls.len()) {
            self.stats.merge_from(sentence.stats);
            self.program_stats.merge_from(sentence.program_stats);
        }

        let stopped = controls
            .last()
            .is_some_and(|control| matches!(control, SinkControl::StopAfter { .. }));
        if !cancelled
            && !stopped
            && let Some(error) = first_error
        {
            return Err(error);
        }
        Ok((controls, cancelled))
    }

    fn finish_batch(&mut self) -> Result<(), ExecutionError> {
        self.inner.finish_batch().map_err(Into::into)
    }
}

/// Share one budget across the blocks in a logical batch.
pub struct BatchOutputBudget(SharedOutputBudget);

pub enum BlockSentenceRecords {
    /// Matches from a run without publication policy, with synthetic matches omitted in raw mode.
    Raw(Vec<Match>),
    Published(Vec<PublishedRecord>),
}

pub struct EvaluatedBlockSummary {
    pub sentences_matched: usize,
    pub tokens_scanned: usize,
    pub matches_found: usize,
    pub policy_stats: PolicyStats,
    pub program_stats: ProgramStats,
    pub span_kinds_observed: Vec<bool>,
}

pub struct BlockMatcher<'a> {
    catalog: &'a BoundCatalog,
    policy: SentencePolicy<'a>,
    span_kinds: Box<[String]>,
    cancel: &'a CancellationFlag,
}

impl<'a> BlockMatcher<'a> {
    /// Constructs a block matcher for `catalog` and `publication`, or returns
    /// `None` when the catalog requires cross-sentence lookaround windows,
    /// enhanced graphs, out-of-set label tracking, or policy tracing.
    #[must_use]
    pub fn new(
        catalog: &'a BoundCatalog,
        publication: Publication,
        cancel: &'a CancellationFlag,
    ) -> Option<Self> {
        let compiled = &catalog.compiled;
        if publication.trace_capacity().is_some()
            || publication.counts_policy_drops()
            || !compiled.lookaround_reach().is_empty()
            || compiled.requires_enhanced_graph()
            || !compiled.label_declarations().is_empty()
        {
            return None;
        }
        let policy = SentencePolicy::new(
            catalog.catalog_policy().clone(),
            catalog.anchor_evaluator(),
            publication.selection(),
        );
        let span_kinds = compiled.span_constraint_kinds().keys().cloned().collect();
        Some(Self {
            catalog,
            policy,
            span_kinds,
            cancel,
        })
    }

    /// Creates a fresh batch-scoped output budget wired to this matcher's
    /// cancellation flag.
    #[must_use]
    pub fn new_batch_budget(&self) -> BatchOutputBudget {
        BatchOutputBudget(SharedOutputBudget::default().with_cancellation(Some(self.cancel)))
    }

    /// Initializes the [`ExecutionReport`] whose policy-program slots match
    /// this catalog's policy.
    #[must_use]
    pub fn initial_report(&self) -> ExecutionReport {
        ExecutionReport {
            program_stats: ProgramStats::for_program(self.catalog.catalog_policy().program()),
            ..ExecutionReport::default()
        }
    }

    pub fn merge_block_summary(
        &self,
        report: &mut ExecutionReport,
        summary: EvaluatedBlockSummary,
    ) {
        report.policy_stats.merge_from(summary.policy_stats);
        report.program_stats.merge_from(summary.program_stats);
        if !summary.span_kinds_observed.is_empty() {
            report
                .span_kinds_observed
                .resize(summary.span_kinds_observed.len(), false);
            for (slot, observed) in report
                .span_kinds_observed
                .iter_mut()
                .zip(summary.span_kinds_observed)
            {
                *slot = *slot || observed;
            }
        }
    }

    /// Calls `on_sentence` in input order on the calling thread.
    pub fn evaluate_block<E>(
        &self,
        sentences: &[BoundTokenSentence],
        budget: &BatchOutputBudget,
        mut on_sentence: impl FnMut(usize, &BoundTokenSentence, BlockSentenceRecords) -> Result<(), E>,
    ) -> Result<EvaluatedBlockSummary, E>
    where
        E: From<ExecutionError>,
    {
        let lease = budget.0.lease();
        let mut sentences_matched = 0usize;
        let mut tokens_scanned = 0usize;
        let mut matches_found = 0usize;
        let mut policy_stats = PolicyStats::default();
        let mut program_stats = ProgramStats::for_program(self.catalog.catalog_policy().program());
        let mut span_kinds_observed = if self.span_kinds.is_empty() {
            Vec::new()
        } else {
            vec![false; self.span_kinds.len()]
        };

        for (index, sentence) in sentences.iter().enumerate() {
            let matches = match self.catalog.find_matches_with_output(sentence, &lease) {
                Ok(matches) => matches,
                Err(BoundExecutionError::Resource(MatchResourceError::BatchOutput { .. })) => {
                    let standalone = OutputBudget::default().with_cancellation(Some(self.cancel));
                    self.catalog
                        .find_matches_with_output(sentence, &standalone)
                        .map_err(ExecutionError::Matching)?
                }
                Err(error) => return Err(ExecutionError::Matching(error).into()),
            };
            tokens_scanned = tokens_scanned
                .checked_add(sentence.len())
                .ok_or(ExecutionError::ResourceAccounting)?;
            matches_found = matches_found
                .checked_add(matches.len())
                .ok_or(ExecutionError::ResourceAccounting)?;
            sentences_matched += usize::from(!matches.is_empty());

            if !self.span_kinds.is_empty() {
                let spans = sentence.spans();
                for (kind, observed) in self.span_kinds.iter().zip(&mut span_kinds_observed) {
                    if !*observed {
                        *observed = spans.iter().any(|span| span.kind == *kind);
                    }
                }
            }

            let records = match &self.policy {
                SentencePolicy::Passthrough => BlockSentenceRecords::Raw(matches),
                SentencePolicy::Raw(policy) => {
                    let mut matches = matches;
                    matches.retain(|record| policy.includes_raw(record));
                    BlockSentenceRecords::Raw(matches)
                }
                SentencePolicy::Apply(policy) => BlockSentenceRecords::Published(policy.evaluate(
                    sentence,
                    Cow::Owned(matches),
                    &mut policy_stats,
                    &mut program_stats,
                    None,
                )?),
            };
            on_sentence(index, sentence, records)?;
        }

        Ok(EvaluatedBlockSummary {
            sentences_matched,
            tokens_scanned,
            matches_found,
            policy_stats,
            program_stats,
            span_kinds_observed,
        })
    }
}
