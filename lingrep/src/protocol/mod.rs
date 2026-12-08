//! Versioned, independently-identifiable `ling` JSONL protocols.

use std::io::{self, Write};

use serde::Serialize;
use thiserror::Error;

pub use lingrep_cli_common::protocol::{
    ProtocolError, classify_json_error, validate_corpus_lifecycle, validate_diagnostic_jsonl,
    validate_jsonl, validate_query_jsonl, validate_query_stream,
};

macro_rules! define_protocol_envelope {
    ($($definition:tt)*) => {
        lingrep_cli_common::define_protocol_envelope!($($definition)*);
    };
}

pub mod attributes;
pub mod capabilities;
pub mod check;
pub mod completions;
pub mod contract;
pub mod contrast;
pub mod diagnostic;
pub mod dictionary;
pub mod diff;
pub mod discovery;
pub mod disk;
pub mod doctor;
pub mod inventory;
pub mod invocation;
pub mod manpages;
pub mod mining;
pub mod neighbors;
pub mod prune;
pub mod query;
pub mod registry;
pub mod sources;
pub mod status;
pub mod table;
pub mod tokenize;
pub mod variants;
pub mod window_counts;

#[cfg(test)]
mod tests;

pub use discovery::ContractId;

#[derive(Debug, Error)]
pub enum OutputError {
    #[error("output I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON serialization error: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
}

impl From<OutputError> for io::Error {
    fn from(error: OutputError) -> Self {
        match error {
            OutputError::Io(source) => source,
            source => io::Error::other(source),
        }
    }
}

impl OutputError {
    /// A closed stdout pipe is an output failure, never a successful prefix.
    pub fn is_broken_pipe(&self) -> bool {
        matches!(self, Self::Io(error) if error.kind() == io::ErrorKind::BrokenPipe)
    }
}

/// Serialize one complete JSON object followed by LF, then flush it. The
/// flush makes one returned success an irreversible published event.
pub fn write_jsonl<W: Write, E: Serialize>(writer: &mut W, event: &E) -> Result<(), OutputError> {
    // Serialize before touching the destination. serde_json otherwise wraps a
    // destination failure in `serde_json::Error`, which loses the typed
    // `BrokenPipe` signal that controls stream completion.
    let mut line = serde_json::to_vec(event)?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()?;
    Ok(())
}

/// Serialize one complete JSON object followed by LF through a caller-owned
/// scratch buffer, **without** flushing.
///
/// Same bytes as [`write_jsonl`], and the same serialize-before-writing order,
/// which is what keeps a closed stdout an [`OutputError::Io`] the caller can
/// recognize as a broken pipe rather than a `serde_json` failure. Two things
/// differ, both deliberate and both only for a high-volume record stream:
///
/// * `scratch` is reused, so serialization does not allocate a fresh line per
///   record. This matters for high-output catalogs.
/// * There is no per-record flush, so a returned success is *not* by itself an
///   irreversible published event. Durability is owed at the logical batch
///   seam instead: [`lingrep_core::execution::MatchSink::finish_batch`] flushes, which
///   is the boundary `RunOutcome::Cancelled` already reports against.
///
/// Serializing straight into the caller's `BufWriter` did not produce a
/// measurable improvement and reclassified a closed pipe as a serialization
/// error.
///
/// A caller that needs a single event to be irreversible on return — a run,
/// definition, diagnostic or complete record — must keep using [`write_jsonl`].
pub fn write_jsonl_buffered<W: Write, E: Serialize>(
    writer: &mut W,
    scratch: &mut Vec<u8>,
    event: &E,
) -> Result<(), OutputError> {
    scratch.clear();
    serde_json::to_writer(&mut *scratch, event)?;
    scratch.push(b'\n');
    writer.write_all(scratch)?;
    Ok(())
}

pub fn validate_tokenize_jsonl(bytes: &[u8]) -> Result<(), ProtocolError> {
    let events = validate_jsonl(
        bytes,
        tokenize::SCHEMA,
        &["run", "sentence", "complete"],
        |line, value| {
            serde_json::from_value::<tokenize::TokenizeEnvelope>(value)
                .map_err(|error| classify_json_error(line, error))
        },
    )?;
    validate_tokenize_stream(events)
}

fn validate_tokenize_stream(events: Vec<tokenize::TokenizeEnvelope>) -> Result<(), ProtocolError> {
    let mut run_corpus = None;
    let mut complete = false;
    for envelope in events {
        if complete {
            return if matches!(envelope.event, tokenize::TokenizeEvent::Complete(_)) {
                Err(ProtocolError::DuplicateComplete)
            } else {
                Err(ProtocolError::EventAfterComplete)
            };
        }
        match envelope.event {
            tokenize::TokenizeEvent::Run(run) if run_corpus.is_none() => {
                run_corpus = Some(run.corpus);
            }
            tokenize::TokenizeEvent::Run(_) => return Err(ProtocolError::DuplicateRun),
            tokenize::TokenizeEvent::Sentence(_) if run_corpus.is_none() => {
                return Err(ProtocolError::MissingRun);
            }
            tokenize::TokenizeEvent::Sentence(sentence) => {
                let valid_stream_id = match run_corpus.as_ref().expect("run corpus set") {
                    query::RunCorpus::Stdin { stream_id } => {
                        sentence.stream_id.as_deref() == Some(stream_id)
                    }
                    query::RunCorpus::Prepared { .. } | query::RunCorpus::Direct { .. } => {
                        sentence.stream_id.is_none()
                    }
                };
                if !valid_stream_id {
                    return Err(ProtocolError::InvalidCorpusLifecycle {
                        message: "sentence stream ID does not match its tokenize run".into(),
                    });
                }
            }
            tokenize::TokenizeEvent::Complete(_) if run_corpus.is_none() => {
                return Err(ProtocolError::MissingRun);
            }
            tokenize::TokenizeEvent::Complete(complete_event) => {
                let run = run_corpus.as_ref().expect("run corpus set");
                validate_corpus_lifecycle(
                    run,
                    &complete_event.corpus,
                    complete_event.coverage,
                    complete_event.termination,
                )?;
                let inventory_is_valid = match run {
                    query::RunCorpus::Prepared { .. } => complete_event.inventory.is_some(),
                    query::RunCorpus::Direct { .. } => {
                        complete_event.inventory.is_some()
                            == (complete_event.coverage == query::Coverage::Full)
                    }
                    query::RunCorpus::Stdin { .. } => complete_event.inventory.is_none(),
                };
                if !inventory_is_valid {
                    return Err(ProtocolError::InvalidCorpusLifecycle {
                        message:
                            "tokenize inventory availability does not match the corpus lifecycle"
                                .into(),
                    });
                }
                complete = true;
            }
        }
    }
    if run_corpus.is_none() {
        Err(ProtocolError::MissingRun)
    } else if complete {
        Ok(())
    } else {
        Err(ProtocolError::MissingComplete)
    }
}

pub fn validate_sources_jsonl(bytes: &[u8]) -> Result<(), ProtocolError> {
    let events = validate_jsonl(
        bytes,
        sources::SCHEMA,
        &["run", "source", "complete"],
        |line, value| {
            serde_json::from_value::<sources::SourcesEnvelope>(value)
                .map_err(|error| classify_json_error(line, error))
        },
    )?;
    validate_run_records(events.into_iter().map(|event| match event.event {
        sources::SourcesEvent::Run(_) => Record::Run,
        sources::SourcesEvent::Source(_) => Record::Entry,
        sources::SourcesEvent::Complete(_) => Record::Complete,
    }))
}

pub fn validate_check_jsonl(bytes: &[u8]) -> Result<(), ProtocolError> {
    let events = validate_jsonl(bytes, check::SCHEMA, &["check"], |line, value| {
        serde_json::from_value::<check::CheckEnvelope>(value)
            .map_err(|error| classify_json_error(line, error))
    })?;
    if events.len() == 1 {
        Ok(())
    } else if events.is_empty() {
        Err(ProtocolError::MissingRun)
    } else {
        Err(ProtocolError::DuplicateComplete)
    }
}

enum Record {
    Run,
    Entry,
    Complete,
}

fn validate_run_records(records: impl IntoIterator<Item = Record>) -> Result<(), ProtocolError> {
    let mut run = false;
    let mut complete = false;
    for record in records {
        if complete {
            return match record {
                Record::Complete => Err(ProtocolError::DuplicateComplete),
                _ => Err(ProtocolError::EventAfterComplete),
            };
        }
        match record {
            Record::Run if !run => run = true,
            Record::Run => return Err(ProtocolError::DuplicateRun),
            Record::Entry if !run => return Err(ProtocolError::MissingRun),
            Record::Entry => {}
            Record::Complete if !run => return Err(ProtocolError::MissingRun),
            Record::Complete => complete = true,
        }
    }
    if !run {
        Err(ProtocolError::MissingRun)
    } else if !complete {
        Err(ProtocolError::MissingComplete)
    } else {
        Ok(())
    }
}
