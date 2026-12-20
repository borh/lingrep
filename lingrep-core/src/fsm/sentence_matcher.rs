use crate::execution::{BoundSentenceInput, window_at};
use crate::fsm::matcher::CompiledCatalog;
use crate::fsm::matcher::resource::SharedOutputBudget;
use crate::fsm::types::Match;
use crate::fsm::{BoundCatalog, BoundExecutionError};
use crate::token_match::TokenInfoTrait;
use rayon::prelude::*;
use std::ops::Range;

fn match_chunk_size(len: usize, threads: usize) -> usize {
    if len == 0 {
        return 1;
    }
    let target_chunks = threads.saturating_mul(2).max(1);
    len.div_ceil(target_chunks).clamp(1, 256)
}

/// Schedules independent sentence matches on a caller-owned Rayon pool.
///
/// Batch-scoped: streaming callers pass only their current chunk rather than
/// collecting an entire corpus before matching.
pub struct SentenceMatcher<'a> {
    matcher: &'a CompiledCatalog,
}

/// Batch-scoped scheduler for schema-bound token storage.
pub struct BoundSentenceMatcher<'a> {
    matcher: &'a BoundCatalog,
    cancel: Option<&'a crate::execution::CancellationFlag>,
}

impl<'a> BoundSentenceMatcher<'a> {
    pub fn new(matcher: &'a BoundCatalog) -> Self {
        Self {
            matcher,
            cancel: None,
        }
    }

    pub(crate) fn with_cancellation(
        mut self,
        cancel: &'a crate::execution::CancellationFlag,
    ) -> Self {
        self.cancel = Some(cancel);
        self
    }

    pub fn match_all(
        &self,
        pool: &rayon::ThreadPool,
        sentences: &[BoundSentenceInput],
    ) -> Result<Vec<Vec<Match>>, BoundExecutionError> {
        let output =
            SharedOutputBudget::for_sentences(sentences.len()).with_cancellation(self.cancel);
        output
            .reserve_buffer::<Result<Vec<Match>, BoundExecutionError>>(
                sentences.len().saturating_mul(4),
            )
            .map_err(BoundExecutionError::Resource)?;
        let mut rows = vec![Vec::new(); sentences.len()];
        let chunk_size = match_chunk_size(sentences.len(), pool.current_num_threads());
        let status: Result<(), BoundExecutionError> = pool.install(|| {
            sentences
                .par_chunks(chunk_size)
                .zip(rows.par_chunks_mut(chunk_size))
                .enumerate()
                .try_for_each(|(chunk_idx, (chunk, out_chunk))| {
                    let lease = output.lease();
                    for (offset, (sentence, slot)) in
                        chunk.iter().zip(out_chunk.iter_mut()).enumerate()
                    {
                        *slot = self
                            .matcher
                            .find_matches_input_with_output(sentence, &lease)
                            .map_err(|error| {
                                error.in_sentence((chunk_idx * chunk_size + offset) as u64)
                            })?;
                    }
                    Ok(())
                })
        });
        output.check().map_err(BoundExecutionError::Resource)?;
        status?;
        Ok(rows)
    }

    /// Matches `sentences[targets]` in order. A `within=` lookaround may
    /// match the neighbouring sentences of the slice.
    ///
    /// `links` holds one entry per sentence and per scope of
    /// [`CompiledCatalog::lookaround_reach`], in that order:
    /// `links[i * scopes + s]` states whether `sentences[i]` continues the
    /// window of `sentences[i - 1]` in scope `s`.
    pub fn match_in_windows(
        &self,
        pool: &rayon::ThreadPool,
        sentences: &[BoundSentenceInput],
        links: &[bool],
        targets: Range<usize>,
    ) -> Result<Vec<Vec<Match>>, BoundExecutionError> {
        let reach: Vec<_> = self
            .matcher
            .compiled
            .lookaround_reach()
            .into_iter()
            .collect();
        if reach.is_empty() {
            let first = targets.start as u64;
            return self
                .match_all(pool, &sentences[targets])
                .map_err(|error| match error {
                    BoundExecutionError::Resource(crate::fsm::MatchResourceError::Sentence {
                        sentence: Some(index),
                        ..
                    }) => error.in_sentence(first + index),
                    other => other,
                });
        }
        let stride = reach.len();
        debug_assert_eq!(links.len(), sentences.len() * stride);
        let output =
            SharedOutputBudget::for_sentences(targets.len()).with_cancellation(self.cancel);
        output
            .reserve_buffer::<Result<Vec<Match>, BoundExecutionError>>(
                targets.len().saturating_mul(4),
            )
            .map_err(BoundExecutionError::Resource)?;
        let mut rows = vec![Vec::new(); targets.len()];
        let chunk_size = match_chunk_size(targets.len(), pool.current_num_threads());
        let target_start = targets.start;
        let status: Result<(), BoundExecutionError> = pool.install(|| {
            rows.par_chunks_mut(chunk_size)
                .enumerate()
                .try_for_each(|(chunk_idx, out_chunk)| {
                    let lease = output.lease();
                    let base = target_start + chunk_idx * chunk_size;
                    for (offset, slot) in out_chunk.iter_mut().enumerate() {
                        let index = base + offset;
                        let windows: Vec<_> = reach
                            .iter()
                            .enumerate()
                            .map(|(scope, (name, reach))| {
                                let window =
                                    window_at(sentences, links, stride, scope, *reach, index);
                                (name, &sentences[window.before], &sentences[window.after])
                            })
                            .collect();
                        *slot = self
                            .matcher
                            .find_matches_input_in_windows_with_output(
                                &sentences[index],
                                &windows,
                                &lease,
                            )
                            .map_err(|error| error.in_sentence(index as u64))?;
                    }
                    Ok(())
                })
        });
        output.check().map_err(BoundExecutionError::Resource)?;
        status?;
        Ok(rows)
    }
}

impl<'a> SentenceMatcher<'a> {
    pub fn new(matcher: &'a CompiledCatalog) -> Self {
        Self { matcher }
    }

    /// Matches every sentence in its input order using the supplied pool.
    /// # Panics
    /// Panics when matching exceeds a resource budget; use [`Self::try_match_all`] to handle this error.
    pub fn match_all<T: TokenInfoTrait + Send + Sync>(
        &self,
        pool: &rayon::ThreadPool,
        sentences: &[Vec<T>],
    ) -> Vec<Vec<Match>> {
        self.try_match_all(pool, sentences)
            .expect("matching exceeded its resource budget")
    }

    /// Preserves sentence order and returns no batch results if matching exceeds a resource budget.
    pub fn try_match_all<T: TokenInfoTrait + Send + Sync>(
        &self,
        pool: &rayon::ThreadPool,
        sentences: &[Vec<T>],
    ) -> Result<Vec<Vec<Match>>, crate::fsm::MatchResourceError> {
        let output = SharedOutputBudget::default();
        output.reserve_buffer::<Result<Vec<Match>, crate::fsm::MatchResourceError>>(
            sentences.len().saturating_mul(4),
        )?;
        let mut rows = vec![Vec::new(); sentences.len()];
        let chunk_size = match_chunk_size(sentences.len(), pool.current_num_threads());
        let status: Result<(), crate::fsm::MatchResourceError> = pool.install(|| {
            sentences
                .par_chunks(chunk_size)
                .zip(rows.par_chunks_mut(chunk_size))
                .try_for_each(|(chunk, out_chunk)| {
                    let lease = output.lease();
                    for (sentence, slot) in chunk.iter().zip(out_chunk.iter_mut()) {
                        *slot = self
                            .matcher
                            .try_find_matches_with(sentence, None, None, &lease)?;
                    }
                    Ok(())
                })
        });
        output.check()?;
        status?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::{CancellationFlag, EnhancedGraphInput};
    use crate::fsm::MatchResourceError;
    use crate::testing::{compile_test_pattern, token};
    use crate::token_match::{BoundTokenSentence, TokenInfo, TokenSchema};

    fn project(
        bound: &BoundCatalog,
        schema: &TokenSchema,
        tokens: &[TokenInfo],
    ) -> BoundSentenceInput {
        let words =
            BoundTokenSentence::project_for_schema(schema, bound.projection(), tokens).unwrap();
        BoundSentenceInput::new(words, EnhancedGraphInput::NotRequested)
    }

    #[test]
    fn bound_batches_preserve_target_order_and_stop_on_cancellation() {
        let compiled = compile_test_pattern("[text=a] followed_by([text=b], within=document)");
        let schema = TokenSchema::unidic_morphology();
        let bound = compiled.bind(&schema).unwrap();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let sentences = ["b", "a", "b", "a", "b", "a", "a", "b"]
            .map(|text| project(&bound, &schema, &[token(text)]));
        let cancel = CancellationFlag::new();
        let scheduler = BoundSentenceMatcher::new(&bound).with_cancellation(&cancel);
        let batch = || scheduler.match_all(&pool, &sentences);
        let window = || {
            scheduler.match_in_windows(
                &pool,
                &sentences,
                &[false, true, false, true, true, true, true, true],
                1..7,
            )
        };
        let hits = compiled.find_matches(&[token("a"), token("b")]);
        assert_eq!(hits.len(), 1);
        assert_eq!(batch().unwrap(), vec![Vec::<Match>::new(); sentences.len()]);
        assert_eq!(
            window().unwrap(),
            [vec![], vec![], hits.clone(), vec![], vec![], hits]
        );
        cancel.cancel();
        for result in [batch(), window()] {
            assert_eq!(
                result,
                Err(BoundExecutionError::Resource(MatchResourceError::Cancelled))
            );
        }
    }

    #[test]
    fn sentence_scheduler_matches_regex_predicates_across_threads() {
        let matcher = compile_test_pattern("[text~/^a+b$/] [text=c]?");
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let sentences = (0..64)
            .map(|index| {
                vec![
                    token(if index % 2 == 0 { "aab" } else { "ab" }),
                    token(if index % 3 == 0 { "c" } else { "x" }),
                ]
            })
            .collect::<Vec<_>>();

        let scheduled = SentenceMatcher::new(&matcher).match_all(&pool, &sentences);
        let sequential = sentences
            .iter()
            .map(|sentence| matcher.find_matches(sentence))
            .collect::<Vec<_>>();

        assert_eq!(scheduled, sequential);
        assert!(scheduled.iter().any(|matches| !matches.is_empty()));
    }

    #[hegel::test(test_cases = 200, derandomize = true)]
    fn sentence_scheduler_preserves_sequential_semantics(tc: hegel::TestCase) {
        use hegel::generators;

        let matcher = compile_test_pattern("[text=a]");
        let thread_count = tc.draw(generators::integers::<usize>().min_value(1).max_value(4));
        let symbols = tc.draw(
            generators::vecs(
                generators::vecs(generators::sampled_from(vec!["a", "b", "x"])).max_size(8),
            )
            .max_size(16),
        );
        tc.target(symbols.len() as f64);
        let sentences: Vec<Vec<_>> = symbols
            .iter()
            .map(|sentence| sentence.iter().map(|symbol| token(symbol)).collect())
            .collect();
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(thread_count)
            .build()
            .expect("bounded generated thread count is valid");
        let expected: Vec<_> = sentences
            .iter()
            .map(|sentence| matcher.find_matches(sentence))
            .collect();
        assert_eq!(
            SentenceMatcher::new(&matcher).match_all(&pool, &sentences),
            expected
        );

        let schema = TokenSchema::unidic_morphology();
        let bound = matcher.bind(&schema).unwrap();
        let projected: Vec<_> = sentences
            .iter()
            .map(|tokens| project(&bound, &schema, tokens))
            .collect();
        assert_eq!(
            BoundSentenceMatcher::new(&bound)
                .match_all(&pool, &projected)
                .unwrap(),
            expected
        );
    }
}
