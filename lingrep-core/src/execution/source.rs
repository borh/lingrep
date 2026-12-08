//! Ordered, bounded sentence sources for the execution protocol.

use std::sync::Arc;

use crate::analysis::TextUnit;
use crate::corpus::document_relations::SentenceRelations;
use crate::corpus::{DivisionId, DocumentId};
use crate::fsm::CompiledCatalog;
use crate::{
    corpus::conllu::EnhancedGraphObservation,
    token_match::{
        AttributeKey, AttributeLocator, AttributeValueRef, BoundTokenSentence, TokenInfo,
        TokenSequence,
    },
};

use super::{ExecutionError, ExecutionLimits};

/// One sentence and its stable position in an execution run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentenceLocation {
    /// Zero-based sentence position in the complete corpus.
    pub corpus_sentence_ordinal: u64,
    /// Stable document identifier assigned at corpus admission.
    pub document_id: DocumentId,
    /// Zero-based document position in the complete corpus.
    pub document_ordinal: u64,
    /// Zero-based sentence position within the document.
    pub document_sentence_ordinal: u64,
    /// Stable logical source name used for diagnostics and result provenance.
    pub source_name: Arc<str>,
    /// Explicitly selected source metadata; absent when projection was not requested.
    pub source_metadata: Option<Arc<serde_json::Map<String, serde_json::Value>>>,
    /// The innermost division of each kind in
    /// [`CompiledCatalog::lookaround_division_kinds`], in that order; absent
    /// when the source does not supply them.
    pub lookaround_divisions: Option<Arc<[Option<DivisionId>]>>,
}

/// How a sentence source treats a sentence whose tokenized residency
/// estimate exceeds `ExecutionLimits::max_tokenized_bytes`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TokenizedAdmission {
    /// Fail the run on the first oversized sentence.
    #[default]
    Fail,
    /// Skip oversized sentences and record omissions on the source; read the
    /// final summary directly from the source after execution completes.
    Omit,
}

/// Omissions recorded by a source running under [`TokenizedAdmission::Omit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OversizedSentenceOmissions {
    /// Sentences omitted as oversized.
    pub count: u64,
    /// Ordinal of the first omitted sentence.
    pub first_ordinal: u64,
    /// Logical source name of the first omitted sentence.
    pub first_source_name: Option<Arc<str>>,
    /// Tokenized residency estimate of the first omitted sentence.
    pub first_actual: usize,
    /// The bound it exceeded.
    pub limit: usize,
}

impl OversizedSentenceOmissions {
    /// Adds one omitted sentence to `omissions`. The first recorded omission
    /// supplies every field except `count`.
    pub fn record(
        omissions: &mut Option<Self>,
        ordinal: u64,
        source_name: Option<Arc<str>>,
        actual: usize,
        limit: usize,
    ) {
        match omissions {
            Some(omissions) => omissions.count += 1,
            None => {
                *omissions = Some(Self {
                    count: 1,
                    first_ordinal: ordinal,
                    first_source_name: source_name,
                    first_actual: actual,
                    limit,
                });
            }
        }
    }
}

#[cfg(any(test, feature = "testing"))]
impl SentenceLocation {
    pub(crate) fn run_local(ordinal: u64) -> Self {
        let sentence_id = crate::corpus::SentenceId::new(ordinal);
        Self {
            source_metadata: None,
            lookaround_divisions: None,
            corpus_sentence_ordinal: sentence_id.get(),
            document_id: DocumentId::new(0),
            document_ordinal: 0,
            document_sentence_ordinal: sentence_id.get(),
            source_name: Arc::from(""),
        }
    }
}

/// The surface count key for a token span. Each observed source gap contributes
/// one space. A multi-token key requires offsets on both sides of each boundary.
///
/// The gap is [`source_space_before`](crate::token_match::source_space_before),
/// the decision [`display_text`](crate::token_match::display_text) shows, so a
/// key equals the displayed text of its span wherever a key exists.
///
/// # Errors
///
/// Returns the sentence location when token text or a required offset is missing.
pub fn surface_group(
    sentence: &dyn TokenSequence,
    span: std::ops::Range<usize>,
    location: &SentenceLocation,
) -> Result<String, ExecutionError> {
    let mut group = String::new();
    for index in span.start..span.end.min(sentence.len()) {
        if index > span.start {
            let spaced =
                crate::token_match::source_space_before(sentence, index).ok_or_else(|| {
                    ExecutionError::MissingSurfaceOffsets {
                        source_name: location.source_name.to_string(),
                        corpus_sentence_ordinal: location.corpus_sentence_ordinal,
                        token_index: index,
                    }
                })?;
            if spaced {
                group.push(' ');
            }
        }
        let word = crate::token_match::display_surface(sentence, index).ok_or_else(|| {
            ExecutionError::MissingRequiredAttribute {
                attribute: "text",
                source_name: location.source_name.to_string(),
                corpus_sentence_ordinal: location.corpus_sentence_ordinal,
                token_index: index,
            }
        })?;
        group.push_str(word);
    }
    Ok(group)
}

/// One sentence and its authoritative position in an execution run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionSentence<T> {
    /// Source-owned sentence provenance carried unchanged through execution.
    pub location: SentenceLocation,
    /// Source-owned sentence payload transferred to the caller.
    pub value: T,
}

/// Whether enhanced graph evidence was requested for one bound sentence.
///
/// `NotRequested` is an execution capability choice, not a claim about the
/// corpus. An [`Observation`](Self::Observation) retains the corpus's own
/// unavailable/incomplete/complete distinction.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnhancedGraphInput {
    NotRequested,
    Observation(EnhancedGraphObservation),
}

/// One schema-bound token sentence and its independently requested graph input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundSentenceInput {
    words: BoundTokenSentence,
    enhanced_graph: EnhancedGraphInput,
    relations: Option<Box<SentenceRelations>>,
}

impl BoundSentenceInput {
    #[must_use]
    pub const fn new(words: BoundTokenSentence, enhanced_graph: EnhancedGraphInput) -> Self {
        Self {
            words,
            enhanced_graph,
            relations: None,
        }
    }

    #[must_use]
    pub fn with_relations(mut self, relations: Option<Box<SentenceRelations>>) -> Self {
        self.relations = relations;
        self
    }

    #[must_use]
    pub fn relations(&self) -> Option<&SentenceRelations> {
        self.relations.as_deref()
    }

    #[must_use]
    pub const fn words(&self) -> &BoundTokenSentence {
        &self.words
    }

    #[must_use]
    pub const fn enhanced_graph(&self) -> &EnhancedGraphInput {
        &self.enhanced_graph
    }

    #[must_use]
    pub fn into_words(self) -> BoundTokenSentence {
        self.words
    }

    /// Owned live bytes charged while this input is resident in execution.
    #[must_use]
    pub fn resident_bytes(&self) -> Option<usize> {
        let words = self.words.resident_bytes().ok()?;
        let graph = match &self.enhanced_graph {
            EnhancedGraphInput::NotRequested => 0,
            EnhancedGraphInput::Observation(observation) => observation.resident_bytes()?,
        };
        words.checked_add(graph)?.checked_add(
            self.relations()
                .map_or(0, SentenceRelations::resident_bytes),
        )
    }
}

impl TokenSequence for BoundSentenceInput {
    fn spans(&self) -> &[crate::token_match::SentenceSpan] {
        self.words.spans()
    }

    fn len(&self) -> usize {
        self.words.len()
    }

    fn char_span(&self, token: usize) -> Option<crate::token_match::CharSpan> {
        self.words.char_span(token)
    }

    fn get(
        &self,
        token: usize,
        attribute: crate::token_match::TokenAttributeIndex,
    ) -> Option<&compact_str::CompactString> {
        TokenSequence::get(&self.words, token, attribute)
    }

    fn get_key(&self, token: usize, key: &AttributeKey) -> Option<&compact_str::CompactString> {
        self.words.get_key(token, key)
    }

    fn value_key(&self, token: usize, key: &AttributeKey) -> Option<AttributeValueRef<'_>> {
        self.words.value_key(token, key)
    }

    fn value_locator(
        &self,
        token: usize,
        locator: &AttributeLocator,
    ) -> Option<AttributeValueRef<'_>> {
        self.words.value_locator(token, locator)
    }
}

/// One physical input batch for the execution protocol.
#[derive(Debug)]
pub enum ExecutionBatch {
    /// Raw UTF-8 sentences that still require tokenization.
    Text(Vec<ExecutionSentence<TextUnit>>),
    /// Already-tokenized sentences, normally decoded from a cache.
    Tokenized {
        /// The batch's sentences, in ascending ordinal order.
        sentences: Vec<ExecutionSentence<Vec<TokenInfo>>>,
        /// Optional exact residency charges, one per sentence; the executor checks their count and sentence limits but trusts the supplied arithmetic.
        charges: Option<Vec<usize>>,
    },
    /// Schema-bound row-major sentences ready for bound lingrep patterns execution.
    BoundTokenized {
        sentences: Vec<ExecutionSentence<BoundSentenceInput>>,
        /// Full-schema admission charges retained from the source artifact.
        charges: Vec<usize>,
    },
}

impl ExecutionBatch {
    /// A tokenized batch whose residency the executor must derive.
    #[must_use]
    pub fn tokenized(sentences: Vec<ExecutionSentence<Vec<TokenInfo>>>) -> Self {
        Self::Tokenized {
            sentences,
            charges: None,
        }
    }

    /// A tokenized batch carrying the exact residency its source computed.
    ///
    /// The charges must be parallel to `sentences` and must equal what
    /// [`estimate_token_info_bytes`](super::estimate_token_info_bytes) would
    /// return for each; the executor validates the first and trusts the second.
    #[must_use]
    pub fn tokenized_with_charges(
        sentences: Vec<ExecutionSentence<Vec<TokenInfo>>>,
        charges: Vec<usize>,
    ) -> Self {
        Self::Tokenized {
            sentences,
            charges: Some(charges),
        }
    }

    #[must_use]
    pub fn bound_tokenized_with_charges(
        sentences: Vec<ExecutionSentence<BoundSentenceInput>>,
        charges: Vec<usize>,
    ) -> Self {
        Self::BoundTokenized { sentences, charges }
    }
}

/// Supplies ordered, fallible physical sentence batches.
///
/// Implementations are obligated to enforce the applicable source limits and
/// must not retain a previously returned batch after the next pull begins.
/// This is a protocol obligation rather than a trust boundary: the executor
/// defensively revalidates every returned batch before tokenization or
/// matching.
pub trait SentenceBatchSource {
    /// Returns the next non-empty batch, or `None` at clean EOF.
    ///
    /// # Errors
    ///
    /// Returns a typed [`ExecutionError`] for invalid limits, rejected input,
    /// source failures, or cache decode failures. Input failures are terminal
    /// and are never converted to clean EOF.
    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError>;

    /// Whether document IDs in text batches are nondecreasing across the stream.
    fn text_document_ids_are_ordered(&self) -> bool {
        false
    }

    /// Declares whether the executor may run this source one batch ahead of
    /// publication, on its own thread.
    ///
    /// Opting in costs one extra resident batch and lets a source that stops
    /// early produce one batch nobody consumes. A source may say yes only if
    /// **how far it read is not observable** — nothing it reports, and nothing
    /// derived from it, may depend on the reader's position rather than on
    /// what was published.
    ///
    /// A prepared-corpus source qualifies: its scope universe is precomputed from
    /// the whole artifact and stays `basis: Corpus` whether or not the run
    /// stopped early. A direct source does not — it reports
    /// `basis: ObservedPrefix`, whose counts are by definition whatever its
    /// reader observed — and has little to gain, since its `next_batch` reads
    /// lines while tokenization happens on the consumer side.
    ///
    /// Wrappers must delegate this alongside `next_batch` so that each source
    /// retains its admission and accounting behavior. There is no default.
    fn wants_lookahead(&self) -> bool;
}

impl<S: SentenceBatchSource + ?Sized> SentenceBatchSource for Box<S> {
    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        (**self).next_batch(limits)
    }

    fn text_document_ids_are_ordered(&self) -> bool {
        (**self).text_document_ids_are_ordered()
    }

    fn wants_lookahead(&self) -> bool {
        (**self).wants_lookahead()
    }
}

impl<S: SentenceBatchSource + ?Sized> SentenceBatchSource for &mut S {
    fn next_batch(
        &mut self,
        limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        (**self).next_batch(limits)
    }

    fn text_document_ids_are_ordered(&self) -> bool {
        (**self).text_document_ids_are_ordered()
    }

    fn wants_lookahead(&self) -> bool {
        (**self).wants_lookahead()
    }
}

/// Returns the cache projection required by a compiled lingrep patterns run.
///
/// Matcher-observed attributes are supplemented with `orth`, which aggregate
/// sinks use to render match and context surfaces.
#[must_use]
pub fn cached_run_attributes(fsm: &CompiledCatalog) -> Vec<AttributeKey> {
    let mut attributes = fsm.execution_attributes();
    let text = AttributeKey::new("text").expect("text is a canonical attribute");
    if !attributes.contains(&text) {
        attributes.push(text);
    }
    attributes.sort_unstable();
    attributes.dedup();
    attributes
}

#[cfg(test)]
mod bound_sentence_input_tests {
    use super::*;
    use crate::token_match::{
        AttributeKind, BoundTokenSentence, SchemaAttribute, TokenSchema, TokenSequence,
    };

    #[test]
    fn wrapper_preserves_schema_key_lookup_used_by_publication() {
        let schema =
            TokenSchema::new([SchemaAttribute::new("text", AttributeKind::Scalar).unwrap()])
                .unwrap();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let words =
            BoundTokenSentence::from_projected_values(&projection, 1, vec![Some("猫".into())])
                .unwrap();
        let text = AttributeKey::new("text").unwrap();
        assert_eq!(
            words
                .get_key(0, &text)
                .map(compact_str::CompactString::as_str),
            Some("猫")
        );

        let input = BoundSentenceInput::new(words, EnhancedGraphInput::NotRequested);
        assert_eq!(
            input
                .get_key(0, &text)
                .map(compact_str::CompactString::as_str),
            Some("猫")
        );
    }

    #[test]
    fn oversized_sentence_omissions_keep_the_first_omission_and_count_the_rest() {
        let mut omissions = None;
        OversizedSentenceOmissions::record(
            &mut omissions,
            3,
            Some(Arc::from("doc.md")),
            2048,
            1024,
        );
        OversizedSentenceOmissions::record(
            &mut omissions,
            9,
            Some(Arc::from("later.md")),
            4096,
            1024,
        );
        assert_eq!(
            omissions,
            Some(OversizedSentenceOmissions {
                count: 2,
                first_ordinal: 3,
                first_source_name: Some(Arc::from("doc.md")),
                first_actual: 2048,
                limit: 1024,
            })
        );
    }
}
