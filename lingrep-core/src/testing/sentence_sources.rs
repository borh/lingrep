//! Bounded sentence sources over in-memory iterators, numbering sentences from
//! zero.

use std::convert::Infallible;
use std::fmt;

use crate::analysis::{InputUnitId, NormalizationPolicy, TextUnit};
use crate::execution::{
    ExecutionBatch, ExecutionError, ExecutionLimits, ExecutionSentence, SentenceBatchSource,
    SentenceLocation, estimate_token_info_bytes,
};
use crate::token_match::TokenInfo;

/// Produces the error a failed source returns on every later pull.
type TerminalFailure = Box<dyn Fn() -> ExecutionError + Send + Sync>;

/// Stores `failure` in `slot` and returns its first error.
fn latch(
    slot: &mut Option<TerminalFailure>,
    failure: impl Fn() -> ExecutionError + Send + Sync + 'static,
) -> ExecutionError {
    let error = failure();
    *slot = Some(Box::new(failure));
    error
}

/// A bounded adapter for an infallible raw-text iterator.
pub struct TextIteratorSource<I> {
    source: FallibleTextIteratorSource<std::iter::Map<I, fn(String) -> Result<String, Infallible>>>,
}

impl<I> TextIteratorSource<I>
where
    I: Iterator<Item = String>,
{
    pub fn new(iterator: I) -> Self {
        Self {
            source: FallibleTextIteratorSource::new(
                iterator.map(Ok as fn(String) -> Result<String, Infallible>),
            ),
        }
    }
}

impl<I> SentenceBatchSource for TextIteratorSource<I>
where
    I: Iterator<Item = String>,
{
    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        self.source.next_batch(limits)
    }

    fn wants_lookahead(&self) -> bool {
        self.source.wants_lookahead()
    }
}

/// A bounded adapter for a raw-text iterator whose next item may fail.
pub struct FallibleTextIteratorSource<I> {
    iterator: I,
    pending: Option<String>,
    next_ordinal: u64,
    terminal_failure: Option<TerminalFailure>,
}

impl<I> FallibleTextIteratorSource<I> {
    pub fn new(iterator: I) -> Self {
        Self {
            iterator,
            pending: None,
            next_ordinal: 0,
            terminal_failure: None,
        }
    }
}

impl<I, E> SentenceBatchSource for FallibleTextIteratorSource<I>
where
    I: Iterator<Item = Result<String, E>>,
    E: fmt::Display,
{
    fn wants_lookahead(&self) -> bool {
        false
    }

    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        if let Some(failure) = &self.terminal_failure {
            return Err(failure());
        }
        limits.validate()?;

        let mut batch = Vec::new();
        let mut input_bytes = 0usize;
        while batch.len() < limits.max_stage_sentences {
            let value = match self.pending.take() {
                Some(value) => value,
                None => match self.iterator.next() {
                    Some(Ok(value)) => value,
                    Some(Err(error)) => {
                        let ordinal = self.next_ordinal;
                        let message = error.to_string();
                        let error =
                            latch(&mut self.terminal_failure, move || ExecutionError::Source {
                                ordinal,
                                message: message.clone(),
                            });
                        if batch.is_empty() {
                            return Err(error);
                        }
                        break;
                    }
                    None => break,
                },
            };

            let value_bytes = value.len();
            if value_bytes > limits.max_sentence_bytes {
                let ordinal = self.next_ordinal;
                let limit = limits.max_sentence_bytes;
                let error = latch(&mut self.terminal_failure, move || {
                    ExecutionError::SentenceTooLarge {
                        ordinal,
                        actual: value_bytes,
                        limit,
                        source_name: None,
                    }
                });
                if batch.is_empty() {
                    return Err(error);
                }
                break;
            }

            let next_input_bytes = input_bytes
                .checked_add(value_bytes)
                .ok_or(ExecutionError::ResourceAccounting)?;
            if !batch.is_empty() && next_input_bytes > limits.max_stage_input_bytes {
                self.pending = Some(value);
                break;
            }

            let ordinal = self.next_ordinal;
            self.next_ordinal = self
                .next_ordinal
                .checked_add(1)
                .ok_or(ExecutionError::ResourceAccounting)?;
            input_bytes = next_input_bytes;
            batch.push(ExecutionSentence {
                location: SentenceLocation::run_local(ordinal),
                value: TextUnit::sentence(
                    InputUnitId::new(ordinal),
                    value,
                    NormalizationPolicy::None,
                )
                .map_err(|error| ExecutionError::Source {
                    ordinal,
                    message: error.to_string(),
                })?,
            });
        }

        Ok((!batch.is_empty()).then_some(ExecutionBatch::Text(batch)))
    }
}

/// A bounded adapter for tokenized iterators that preserve read/decode errors.
pub struct FallibleTokenizedIteratorSource<I> {
    iterator: I,
    next_ordinal: u64,
    terminal_failure: Option<TerminalFailure>,
}

impl<I> FallibleTokenizedIteratorSource<I> {
    pub fn new(iterator: I) -> Self {
        Self {
            iterator,
            next_ordinal: 0,
            terminal_failure: None,
        }
    }
}

impl<I, E> SentenceBatchSource for FallibleTokenizedIteratorSource<I>
where
    I: Iterator<Item = Result<Vec<TokenInfo>, E>>,
    E: fmt::Display,
{
    fn wants_lookahead(&self) -> bool {
        false
    }

    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        if let Some(failure) = &self.terminal_failure {
            return Err(failure());
        }
        limits.validate()?;

        let ordinal = self.next_ordinal;
        let value = match self.iterator.next() {
            Some(Ok(value)) => value,
            Some(Err(error)) => {
                let message = error.to_string();
                return Err(latch(&mut self.terminal_failure, move || {
                    ExecutionError::Source {
                        ordinal,
                        message: message.clone(),
                    }
                }));
            }
            None => return Ok(None),
        };
        let actual = estimate_token_info_bytes(&value)?;
        if actual > limits.max_tokenized_bytes {
            let limit = limits.max_tokenized_bytes;
            return Err(latch(&mut self.terminal_failure, move || {
                ExecutionError::TokenizedSentenceTooLarge {
                    ordinal,
                    actual,
                    limit,
                    source_name: None,
                }
            }));
        }

        self.next_ordinal = self
            .next_ordinal
            .checked_add(1)
            .ok_or(ExecutionError::ResourceAccounting)?;
        Ok(Some(ExecutionBatch::tokenized(vec![ExecutionSentence {
            location: SentenceLocation::run_local(ordinal),
            value,
        }])))
    }
}
