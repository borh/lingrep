use lingrep_core::execution::{
    BlockMatcher, BlockSentenceRecords, CancellationFlag, ExecutionError, ExecutionLimits,
    ExecutionProgress, MatchSink, Publication, SentenceLocation,
};
use lingrep_core::fsm::{BoundExecutionError, MatchResourceError};
use lingrep_core::token_match::BoundTokenSentence;
use lingrep_corpus::PreparedSentenceSource;
use rayon::ThreadPool;

use super::{ExecutionCliConfig, MatchingQuerySession, MatchingRunOutcome, TerminalArbiter};

/// Workers build independent results. Only the ordered commit may update the sink.
pub(crate) trait BlockSink: MatchSink<Error = ExecutionError> + Sync {
    type Block: Send;

    fn begin_block(&self, sentences: usize) -> Self::Block;

    fn collect_sentence(
        &self,
        block: &mut Self::Block,
        location: &SentenceLocation,
        sentence: &BoundTokenSentence,
        records: BlockSentenceRecords,
    ) -> Result<(), ExecutionError>;

    /// Returns the published record count or `None` on cancellation.
    fn commit_block(
        &mut self,
        block: Self::Block,
        cancel: &CancellationFlag,
    ) -> Result<Option<usize>, ExecutionError>;
}

struct WavePlan<'a> {
    source: &'a mut PreparedSentenceSource,
    matcher: BlockMatcher<'a>,
    pool: &'a ThreadPool,
    max_batches: usize,
}

impl MatchingQuerySession {
    fn wave_plan<'a>(
        &'a mut self,
        sink: &impl BlockSink,
        publication: Publication,
        limits: &ExecutionLimits,
        cancel: &'a CancellationFlag,
    ) -> Option<WavePlan<'a>> {
        if sink.counts_token_windows() || self.sentence_sample.is_some() {
            return None;
        }
        let source = self.source.as_prepared_mut()?;
        if !source.supports_block_local_waves() {
            return None;
        }
        Some(WavePlan {
            source,
            matcher: BlockMatcher::new(&self.bound, publication, cancel)?,
            pool: &self.pool,
            max_batches: PreparedSentenceSource::wave_batch_limit(limits, &self.pool),
        })
    }

    pub(in crate::commands) fn execute_with_blocks<S: BlockSink>(
        mut self,
        publication: Publication,
        config: &ExecutionCliConfig,
        terminal: &TerminalArbiter,
        sink: &mut S,
        progress: &mut impl FnMut(ExecutionProgress, &S),
    ) -> Result<MatchingRunOutcome, ExecutionError> {
        let cancel = terminal.cancellation();
        let Some(plan) = self.wave_plan(sink, publication, &config.limits, cancel) else {
            return self.execute(publication, config, terminal, sink, progress);
        };

        config.limits.validate()?;
        let mut report = plan.matcher.initial_report();
        let mut max_tokenized_bytes = 0;
        while !cancel.is_cancelled() {
            let budgets: Vec<_> = (0..plan.max_batches)
                .map(|_| plan.matcher.new_batch_budget())
                .collect();
            let wave =
                plan.source
                    .run_block_wave(&config.limits, plan.max_batches, plan.pool, |block| {
                        let count = block.sentences.len();
                        let mut result = sink.begin_block(count);
                        let summary = plan
                            .matcher
                            .evaluate_block(
                                &block.sentences,
                                &budgets[block.batch_index],
                                |idx, sentence, records| {
                                    sink.collect_sentence(
                                        &mut result,
                                        &block.locations[idx],
                                        sentence,
                                        records,
                                    )
                                },
                            )
                            .map_err(|error: ExecutionError| {
                                error.with_corpus_sentence(|index| {
                                    Some(block.locations.get(index)?.corpus_sentence_ordinal)
                                })
                            })?;
                        Ok((count, summary, result))
                    });
            let batches = match wave {
                Ok(Some(batches)) => batches,
                Ok(None) if !cancel.is_cancelled() => {
                    return Ok(self.into_completed(report, max_tokenized_bytes));
                }
                Ok(None)
                | Err(ExecutionError::Matching(BoundExecutionError::Resource(
                    MatchResourceError::Cancelled,
                ))) => break,
                Err(error) => return Err(error),
            };

            for batch in batches {
                if cancel.is_cancelled() {
                    return Ok(MatchingRunOutcome::Cancelled);
                }
                max_tokenized_bytes = max_tokenized_bytes.max(batch.peak_partition_bytes);
                for (count, summary, result) in batch.blocks {
                    if cancel.is_cancelled() {
                        return Ok(MatchingRunOutcome::Cancelled);
                    }
                    let Some(emitted) = sink.commit_block(result, cancel)? else {
                        return Ok(MatchingRunOutcome::Cancelled);
                    };
                    report.counts.observe_block(
                        count,
                        summary.sentences_matched,
                        summary.tokens_scanned,
                        summary.matches_found,
                        emitted,
                    )?;
                    plan.matcher.merge_block_summary(&mut report, summary);
                }
                sink.finish_batch()?;
                progress(report.counts, sink);
            }
        }
        Ok(MatchingRunOutcome::Cancelled)
    }
}
