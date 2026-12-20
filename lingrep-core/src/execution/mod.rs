//! Bounded execution primitives shared by streaming runners.

mod admission;
mod sampling;
mod scan_observation;
// Uses only POSIX APIs (`setpgid`, `kill`, `O_NOFOLLOW`), so gated on `unix` rather than `linux`.
#[cfg(unix)]
mod external_process;
mod limits;
mod native_source;
mod policy_sink;
mod record_reader;
mod runner;
mod source;
mod windows;

pub use admission::SentenceAdmission;
#[cfg(unix)]
pub use external_process::{
    DiagnosticCallback, ExternalAdapterCancellation, ExternalAdapterCommand,
    ExternalAdapterProcess, ExternalProcessError, VerifiedAdapterManifest,
};
pub use limits::{
    DEFAULT_MAX_INPUT_RECORD_BYTES, DEFAULT_MAX_SENTENCE_BYTES, DEFAULT_MAX_STAGE_INPUT_BYTES,
    DEFAULT_MAX_STAGE_SENTENCES, DEFAULT_MAX_TOKENIZED_BYTES, ExecutionError, ExecutionLimits,
    estimate_token_info_bytes,
};
pub use native_source::NativeAnalysisSource;
pub use policy_sink::{
    BatchOutputBudget, BlockMatcher, BlockSentenceRecords, EvaluatedBlockSummary, PolicySelection,
    PolicySink, Publication,
};
pub use record_reader::{BoundedRecordError, BoundedRecordReader, BoundedRecordStats};
pub use runner::{
    AnalysisBinding, CancellationFlag, ExecutionProgress, ExecutionReport, ExecutionRun, MatchSink,
    NoSession, PARTITION_PUBLICATION_WIDTH, ProgressSink, RunOutcome, SinkControl,
    TokenizedBatchObservation, TokenizedBatchObserver, execute_analyzed, execute_observed,
    publish_ordered,
};
pub use sampling::{CorpusSample, RATE_SCALE, SampledSentences, reservoir_draw};
pub use scan_observation::ScanObservations;
pub use source::{
    BoundSentenceInput, EnhancedGraphInput, ExecutionBatch, ExecutionSentence,
    OversizedSentenceOmissions, SentenceBatchSource, SentenceLocation, TokenizedAdmission,
    cached_run_attributes, surface_group,
};
pub use windows::explain_in_windows;
pub(crate) use windows::{WindowLinks, window_at};

#[cfg(unix)]
mod external_session;
#[cfg(unix)]
pub use external_session::{
    ExternalAnalyzerLanes, ExternalAnalyzerSession, published_descriptor, published_schema,
};
