use std::sync::Arc;

use lingrep_core::token_match::TokenInfoSentence;
use thiserror::Error;

use super::{
    CaptureOrdinal, InspectionProjector, MatchInspection, ResolvedCapture, TokenInspection,
};
use crate::corpus_runtime::{BoundCorpusReader, CorpusReadError, CorpusReader};
use crate::snapshot::{CaptureDescriptor, CaptureSpanRef, CompletedSnapshot, MatchRef, PatternKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InspectionError {
    #[error("the displayed results belong to an older corpus cache")]
    StaleCorpus,
    #[error("pattern not found")]
    UnknownPattern,
    #[error("retained match not found")]
    UnknownReference,
    #[error("stored match span is invalid")]
    InvalidSpan,
    #[error("the corpus cache could not be decoded")]
    CacheCorruption,
    #[error("token is outside the visible match context")]
    UnknownToken,
}

pub struct SnapshotInspector {
    snapshot: Arc<CompletedSnapshot>,
    reader: BoundCorpusReader,
}

impl SnapshotInspector {
    pub fn bind(
        snapshot: Arc<CompletedSnapshot>,
        reader: CorpusReader,
    ) -> Result<Self, InspectionError> {
        let bound = reader
            .bind(&snapshot.corpus_identity)
            .ok_or(InspectionError::StaleCorpus)?;
        Ok(Self {
            snapshot,
            reader: bound,
        })
    }

    pub async fn match_view(
        &self,
        pattern: PatternKey,
        reference_ordinal: usize,
        context: usize,
    ) -> Result<MatchInspection, InspectionError> {
        let (tokens, reference) = self.resolve_match(pattern, reference_ordinal).await?;
        self.project_reference(&tokens, &reference, context)
    }

    pub fn reader_clone(&self) -> BoundCorpusReader {
        self.reader.clone()
    }

    /// Project an already-decoded sentence for a borrowed match reference.
    /// Synchronous and I/O-free: the caller decodes the sentence (via
    /// `BoundCorpusReader::decode_sentences`) first. Removes the ordinal re-scan.
    pub fn project_reference(
        &self,
        tokens: &TokenInfoSentence,
        reference: &MatchRef,
        context: usize,
    ) -> Result<MatchInspection, InspectionError> {
        let mut captures = Vec::with_capacity(reference.captures.len());
        self.check_reference(reference, tokens.len(), |descriptor, capture| {
            captures.push(ResolvedCapture {
                ordinal: CaptureOrdinal::new(captures.len()),
                name: descriptor.name.clone(),
                path: descriptor.path.clone(),
                span: capture.span.clone(),
            });
        })?;
        Ok(InspectionProjector::project_match(
            tokens,
            reference.span.clone(),
            &captures,
            context,
        ))
    }

    pub(crate) fn reference_text(
        &self,
        tokens: &dyn lingrep_core::token_match::TokenSequence,
        reference: &MatchRef,
    ) -> Result<(String, String, String), InspectionError> {
        self.check_reference(reference, tokens.len(), |_, _| {})?;
        Ok(super::kwic_orth_split(tokens, reference.span.clone()))
    }

    fn check_reference(
        &self,
        reference: &MatchRef,
        token_count: usize,
        mut visit: impl FnMut(&CaptureDescriptor, &CaptureSpanRef),
    ) -> Result<(), InspectionError> {
        if reference.span.start > reference.span.end || reference.span.end > token_count {
            return Err(InspectionError::InvalidSpan);
        }
        for capture in &reference.captures {
            let descriptor = self
                .snapshot
                .capture(capture.capture_key)
                .ok_or(InspectionError::InvalidSpan)?;
            if descriptor.pattern_key != reference.pattern_key
                || capture.span.start > capture.span.end
                || capture.span.start < reference.span.start
                || capture.span.end > reference.span.end
            {
                return Err(InspectionError::InvalidSpan);
            }
            visit(descriptor, capture);
        }
        Ok(())
    }

    pub async fn token(
        &self,
        pattern: PatternKey,
        reference_ordinal: usize,
        token_index: usize,
        context: usize,
    ) -> Result<TokenInspection, InspectionError> {
        let (tokens, reference) = self.resolve_match(pattern, reference_ordinal).await?;
        self.check_reference(&reference, tokens.len(), |_, _| {})?;
        let visible = reference.span.start.saturating_sub(context)
            ..reference.span.end.saturating_add(context).min(tokens.len());
        if !visible.contains(&token_index) {
            return Err(InspectionError::UnknownToken);
        }
        Ok(InspectionProjector::project_token(&tokens[token_index]))
    }

    pub(crate) async fn reference(
        &self,
        pattern: PatternKey,
        ordinal: usize,
    ) -> Result<MatchRef, InspectionError> {
        let descriptor = self
            .snapshot
            .pattern(pattern)
            .ok_or(InspectionError::UnknownPattern)?;
        if ordinal as u64 >= descriptor.exact_total {
            return Err(InspectionError::UnknownReference);
        }
        if let Some(index) = &self.snapshot.result_index {
            return index
                .at_rank(pattern, ordinal as u64, 1)
                .await
                .map_err(|_| InspectionError::InvalidSpan)?
                .pop()
                .map(|row| row.reference)
                .ok_or(InspectionError::UnknownReference);
        }
        self.snapshot
            .match_ref(pattern, ordinal)
            .cloned()
            .ok_or(InspectionError::UnknownReference)
    }

    async fn resolve_match(
        &self,
        pattern: PatternKey,
        reference_ordinal: usize,
    ) -> Result<(TokenInfoSentence, MatchRef), InspectionError> {
        let reference = self.reference(pattern, reference_ordinal).await?;
        let tokens = self
            .reader
            .sentence(reference.sentence_index)
            .await
            .map_err(map_cache_error)?
            .ok_or(InspectionError::InvalidSpan)?;
        Ok((tokens, reference))
    }
}

fn map_cache_error(error: CorpusReadError) -> InspectionError {
    match error {
        CorpusReadError::Corruption(_) => InspectionError::CacheCorruption,
    }
}
