//! Immutable prepared-corpus storage primitives.
//!
//! A published prepared-corpus component must remain byte-for-byte immutable for the
//! duration of every open reader and execution run. V1 projected decode checks a
//! stored block's checksum whenever it loads that block; complete verification remains
//! the explicit whole-artifact operation.
//!
//! ```compile_fail
//! use lingrep_corpus::TokenEncoding;
//! ```
//!
//! The physical prepared-token generation is private. Execution consumers use
//! [`PreparedSentenceSource`] values obtained from [`CorpusArtifact`].
//!
//! ```
//! fn accept_prepared_source(_: lingrep_corpus::PreparedSentenceSource) {}
//! ```
//!
//! ```compile_fail
//! use lingrep_corpus::TokenV6Reader;
//! ```
//!
//! ```compile_fail
//! use lingrep_corpus::publish_file_noreplace;
//! ```
//!
//! ```compile_fail
//! use lingrep_corpus::{LocationDocument, LocationWriter, MappedLocations};
//! ```
//!
//! ```compile_fail
//! use lingrep_corpus::ProvenanceWriter;
//! ```

mod document_relations;
pub use document_relations::{DocumentAnnotationCoverage, RelationLayerCoverage};
pub use lingrep_core::corpus::document_relations::StoredRelation;
mod artifact;
pub mod build_window;
mod count_table;
mod mapped_index;
pub mod mining;
pub use count_table::{
    Admission, COUNT_TABLE_FORMAT, COUNT_TABLE_VERSION, Contrast, ContrastRow, ContrastRows,
    CountTable, CountTableError, CountTableKey, CountTableStats, CountTableVocabulary,
    CountTableWriter, Direction, DocumentCount, DocumentMask, DocumentOccurrences,
    DocumentPosition, DocumentTotals, EntrySentences, FieldValue, Group, GroupKind, GroupSchema,
    KeyEquals, KeyFieldError, KeySubset, PatternTop, PatternTotal, RankedContrast, ScopeCount,
    ScopeRelation, Scopes, SentenceCount, StagedCountTable, TableRows, TopResult, TopRow,
    ValueCount, VerifiedCountTable,
};
mod metadata_groups;
mod value_slots;
pub use metadata_groups::{
    MetadataHits, MetadataIndex, MetadataRow, MetadataRows, MetadataTally, weighted_pattern_counts,
};
pub use value_slots::{DocumentSlots, TooManyValues, ValueSlots};
mod enhanced;
mod error;
mod exclusions;
pub mod fs_capability;
mod identity;
mod locations;
mod manifest;
pub use manifest::{SentenceTruncation, is_prepared_artifact};
mod postings;
mod provenance;
mod publication;
mod reading;
mod sections;
pub use fs_capability::rename_noreplace;
pub use publication::{
    PublicationError, StagingDirectory, StagingLeftover, StagingStatus, staging_leftovers,
};
pub use reading::{
    HighlightRange, OccurrenceAnchor, PageRequest, READING_SIDECAR_FORMAT, READING_SIDECAR_VERSION,
    ReadingDocument, ReadingPage, ReadingSidecar, ReadingSidecarError, ReadingSidecarKey,
    ReadingSidecarStats, ReadingSidecarWriter, SentenceAnchor, StagedReadingSidecar,
};
pub use sections::{SectionOverlap, SectionSpan, SectionSpans, SectionSweep, SectionSweepError};
mod scratch;
mod sentence_walk;
mod sentence_windows;
pub use sentence_windows::SentenceWindows;
mod siblings;
mod sidecar;
mod tokens;
mod verify;
pub mod word_vectors;

pub use artifact::{
    AnalyzerRecord, BuildConfig, CORPUS_ARTIFACT_FORMAT_GENERATION, CorpusArtifact, CorpusBuilder,
    IdentityScheme, MAX_PROVENANCE_PAGE_SIZE, ParsedArtifactName, PendingSentence,
    PreparedIdentity, SentenceProvenance, StoredDocument, TrustClass, canonical_artifact_path,
    format_identity, parse_artifact_name, vibrato_fixture_descriptor,
};
pub use error::CorpusError;
pub use exclusions::SentenceExclusions;
pub mod scope_resolution;
pub use identity::{
    AdmissionIdentity, AnalysisIdentity, AnalysisInputs, DictionaryFingerprint, HashingReader,
    IdentityError, ObservedSources, ReaderIdentity, SourceIdentity, SourceObservation,
    TokenSchemaIdentity, derive_analysis_identity,
};
pub use lingrep_core::corpus::{DocumentId, SentenceId};
pub use lingrep_core::execution::SentenceLocation;
pub use provenance::{
    ActiveRegion, BlockOn, BlockingProvenance, DivisionMetadataRow, DocumentMetadataPages,
    DocumentMetadataRow, MAX_SECTION_LABELS, MetadataValueFrequency, ParagraphRange,
    ProvenanceView, RegionSpanRow, RichSentenceMetadata, RichSentenceProvenance, SectionCoverage,
    SentenceReadingRanges, StoredSentenceAnalysis, StoredSurfaceAlignment,
};
pub use scope_resolution::{
    PreparedScopeError, ScopeResolution, ScopeResolutionError, resolve_prepared_scope,
    resolve_scope,
};
pub use siblings::{
    BuildOutcome, PruneLeftover, PruneLeftoverKind, Realization, RealizationRequest,
    SiblingRealization, SiblingReport, SiblingScan, artifact_bytes, containing_directory,
    finish_prune_leftover, foreign_entries, is_newer_format, is_older_format, prune_leftovers,
    recorded_source_identity, remove_older_format, remove_realization,
};
pub use tokens::{
    PreparedBlock, PreparedSentenceSource, PreparedTokenReader, PreparedWaveBatch, SpanKindCounts,
};
pub use verify::{ComponentVerification, VerificationReport};

/// Executes `work` inside `pool` when a caller-owned pool is supplied, or
/// directly on the current thread (inheriting any enclosing Rayon pool) otherwise.
pub(crate) fn in_pool<R: Send>(
    pool: Option<&rayon::ThreadPool>,
    work: impl FnOnce() -> R + Send,
) -> R {
    match pool {
        Some(pool) => pool.install(work),
        None => work(),
    }
}
