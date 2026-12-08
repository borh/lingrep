//! Analyzer-neutral admitted text and morphology values.

pub(crate) mod analyzer;
mod annotations;
mod batch;
mod descriptor;
mod external;
mod lanes;
mod native;
mod provenance;
mod segmentation;
mod sudachi;
mod text;
pub(crate) mod vibrato;
mod view;

pub use analyzer::{AnalysisError, AnalyzerPlan, AnalyzerSession};
pub use annotations::{AnnotatedAnalysisSession, AnnotatedText, TextAnnotation};
pub use batch::{AnalyzedInput, AnalyzedSentence, SurfaceToken, ValidatedAnalysisBatch};
pub use descriptor::{
    AnalyzerDescriptor, AnalyzerFamily, ExecutionProvenance, ExtractionProfile, SegmentationMode,
    SemanticAnalysisIdentity, declared_token_schema,
};
#[cfg(unix)]
pub(crate) use external::ExternalBatchUsage;
pub(crate) use external::{ExternalBatchAssembler, ExternalBatchBounds};
pub use external::{
    ExternalComponent, ExternalErrorCategory, ExternalProtocolError, ExternalProtocolLimits,
    ExternalRunConfig, ExternalTranscript, ExternalValidatedBatch, ExternalWarning,
    external_component_closure_digest,
};
pub use lanes::AnalyzerLanes;
#[cfg(unix)]
pub(crate) use lanes::partition_by_bytes;
pub use native::{NativeAnalyzerPlan, NativeAnalyzerSession};
pub use provenance::TextUnitProvenance;
pub use segmentation::JapaneseSegmentationPolicy;
pub use sudachi::{
    SudachiConfig, SudachiEdition, SudachiLoadError, SudachiPlan, SudachiResources, SudachiSession,
    SudachiSplit,
};
pub use text::{
    InputUnitId, NormalizationPolicy, SourceRange, TextUnit, TextUnitError, TextUnitIdentity,
    TextUnitKind,
};
pub use vibrato::{
    LexiconEnumerationError, ReadingSearchError, UserLexiconError, VibratoPlan, VibratoSession,
    for_each_feature_field as visit_unidic_fields,
};
pub use view::{AnalysisView, OffsetMap, SourceSpan, ViewFold, ViewSpan};
pub(crate) use view::{
    CodePointCursor, SourceBoundaries, TEXT_KEY_REVISION, UNPROTECTED, text_key,
};
