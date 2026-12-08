use std::num::NonZeroU64;

use lingrep_core::execution::{ExecutionError, SentenceLocation};

use crate::PreparedTokenReader;

pub struct SentenceWindows {
    size: NonZeroU64,
    document: Option<u64>,
    document_tokens: u64,
    original_positions: Option<PreparedTokenReader>,
    next_sentence: u64,
}

impl SentenceWindows {
    pub fn new(size: NonZeroU64, original_positions: Option<PreparedTokenReader>) -> Self {
        Self {
            size,
            document: None,
            document_tokens: 0,
            original_positions,
            next_sentence: 0,
        }
    }

    pub fn assign(
        &mut self,
        location: &SentenceLocation,
        words: u64,
    ) -> Result<u64, ExecutionError> {
        let same_document = self.document == Some(location.document_ordinal);
        if !same_document {
            self.document = Some(location.document_ordinal);
            self.document_tokens = 0;
        }
        if let Some(reader) = &mut self.original_positions {
            let ordinal = location.corpus_sentence_ordinal;
            let first = if same_document {
                self.next_sentence
            } else {
                ordinal
                    .checked_sub(location.document_sentence_ordinal)
                    .ok_or(ExecutionError::ResourceAccounting)?
            };
            let skipped = reader
                .count_tokens_in_sentences(first..ordinal)
                .map_err(|error| ExecutionError::Source {
                    ordinal: first,
                    message: error.to_string(),
                })?;
            self.next_sentence = add(ordinal, 1)?;
            self.document_tokens = add(self.document_tokens, skipped)?;
        }
        let window = self.document_tokens / self.size;
        self.document_tokens = add(self.document_tokens, words)?;
        Ok(window)
    }
}

fn add(left: u64, right: u64) -> Result<u64, ExecutionError> {
    left.checked_add(right)
        .ok_or(ExecutionError::ResourceAccounting)
}
