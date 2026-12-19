//! Bounded direct-input adapters for the shared execution protocol.

mod batching;
mod discovery;
mod display;
mod hashing;

pub use lingrep_core::execution::{BoundedRecordError, BoundedRecordReader, BoundedRecordStats};

pub use batching::{DirectSentenceSource, DirectSourceStats, source_from_events};
pub(crate) use batching::{
    OversizedSentenceOmissionSummary, source_from_events_skipping_oversized,
};

pub use discovery::{
    AdmittedFilesystemEvents, FilesystemCorpusEvents, FilesystemObservation,
    admitted_filesystem_events, scoped,
};
pub(crate) use discovery::{
    directory_file_kind, execution_discovery_error, open_bccwj_discovery, open_corpus_document,
    stdin_events, validate_root_reader_compatibility,
};

pub use display::{
    MissingRequiredAttribute, displayed_text, matched_orth_tokens, matched_surface,
    matched_surface_into, project_context,
};

pub(crate) use hashing::identity_io_error;
pub use hashing::{
    HashingReader, OrderedInventoryObservation, StdinObservation, StdinReader, encode_digest,
    validate_ordered_inventory,
};
