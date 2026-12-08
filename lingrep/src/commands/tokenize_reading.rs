use std::io::Read as _;
use std::path::Path;

use lingrep_core::analysis::VibratoSession;
use lingrep_core::execution::{
    BoundSentenceInput, EnhancedGraphInput, ExecutionBatch, ExecutionError, ExecutionLimits,
    ExecutionSentence, SentenceBatchSource, SentenceLocation,
};
use lingrep_core::token_match::{BoundProjection, BoundTokenSentence};
use serde_json::Value;

use super::query_source::{BoxQuerySource, QueryInputStats, QuerySentenceSource};

pub(super) fn read_lexicon(path: &Path, limit: usize) -> Result<Vec<u8>, crate::error::CliError> {
    use crate::error::CliError;

    let io_error = |source| CliError::InputIo {
        path: path.to_owned(),
        source,
    };
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(io_error)?
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > limit {
        return Err(CliError::InvalidArgs(format!(
            "User lexicon exceeds {limit} bytes"
        )));
    }
    Ok(bytes)
}

pub(super) struct ReadingSource {
    source: BoxQuerySource,
    session: VibratoSession,
    projection: BoundProjection,
}

impl ReadingSource {
    pub(super) fn new(
        source: BoxQuerySource,
        session: VibratoSession,
        projection: BoundProjection,
    ) -> Self {
        Self {
            source,
            session,
            projection,
        }
    }
}

pub(super) fn document_field<'a>(location: &'a SentenceLocation, key: &str) -> Option<&'a Value> {
    location.source_metadata.as_ref()?.get("document")?.get(key)
}

impl SentenceBatchSource for ReadingSource {
    fn wants_lookahead(&self) -> bool {
        self.source.wants_lookahead()
    }

    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        let Some(batch) = self.source.next_batch(limits)? else {
            return Ok(None);
        };
        let ExecutionBatch::Text(sentences) = batch else {
            return Err(ExecutionError::Source {
                ordinal: 0,
                message: "reading-constrained analysis requires text input".into(),
            });
        };
        let mut output = Vec::with_capacity(sentences.len());
        let mut charges = Vec::with_capacity(sentences.len());
        let mut aggregate = 0_usize;
        for ExecutionSentence { value, location } in sentences {
            let ordinal = location.corpus_sentence_ordinal;
            let failure = |message: String| ExecutionError::Source { ordinal, message };
            let reading = document_field(&location, "reading")
                .and_then(Value::as_str)
                .ok_or_else(|| failure("reading-constrained analysis requires a reading".into()))?;
            let words = match self
                .session
                .tokenize_with_reading(value.text(), reading, &self.projection)
                .map_err(|error| failure(error.to_string()))?
            {
                Some(words) => words,
                None => BoundTokenSentence::from_projected_values(&self.projection, 0, Vec::new())
                    .map_err(|error| failure(error.to_string()))?,
            };
            let charge = words
                .resident_bytes()
                .map_err(|_| ExecutionError::ResourceAccounting)?;
            aggregate = aggregate
                .checked_add(charge)
                .ok_or(ExecutionError::ResourceAccounting)?;
            if aggregate > limits.max_tokenized_bytes {
                return Err(ExecutionError::TokenizedSentenceTooLarge {
                    ordinal,
                    actual: aggregate,
                    limit: limits.max_tokenized_bytes,
                    source_name: Some(location.source_name.to_string()),
                });
            }
            charges.push(charge);
            output.push(ExecutionSentence {
                value: BoundSentenceInput::new(words, EnhancedGraphInput::NotRequested),
                location,
            });
        }
        Ok(Some(ExecutionBatch::bound_tokenized_with_charges(
            output, charges,
        )))
    }
}

impl QuerySentenceSource for ReadingSource {
    fn into_stats(self: Box<Self>) -> QueryInputStats {
        self.source.into_stats()
    }
}
