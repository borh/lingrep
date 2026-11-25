//! Typed `ling` JSONL protocols shared by the `ling` and `lingrep-web` binaries.

use thiserror::Error;

pub mod diagnostic;
pub mod diff;
pub mod query;

#[doc(hidden)]
pub fn deserialize_expected_schema<'de, D: serde::Deserializer<'de>>(
    expected: &str,
    message: &str,
    deserializer: D,
) -> Result<String, D::Error> {
    use serde::{Deserialize as _, de::Error as _};
    let schema = String::deserialize(deserializer)?;
    if schema == expected {
        Ok(schema)
    } else {
        Err(D::Error::custom(message))
    }
}

#[macro_export]
macro_rules! define_protocol_envelope {
    (
        $(#[$meta:meta])*
        pub struct $name:ident($event:ty),
        schema = $schema:expr,
        error = $error:literal
        $(, extra_derives = [$($extra:path),* $(,)?])?
        $(,)?
    ) => {
        $(#[$meta])*
        #[derive(
            Clone,
            Debug,
            PartialEq,
            $($($extra,)*)?
            serde::Serialize,
            serde::Deserialize,
            schemars::JsonSchema,
        )]
        pub struct $name {
            #[serde(deserialize_with = "deserialize_schema")]
            pub schema: String,
            #[serde(flatten)]
            pub event: $event,
        }

        fn deserialize_schema<'de, D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> Result<String, D::Error> {
            $crate::protocol::deserialize_expected_schema($schema, $error, deserializer)
        }

        impl $name {
            #[must_use]
            pub fn new(event: $event) -> Self {
                Self {
                    schema: $schema.into(),
                    event,
                }
            }
        }
    };
    (
        $(#[$meta:meta])*
        pub struct $name:ident($event:ident :: $variant:ident($data:ty)),
        schema = $schema:expr
        $(, extra_derives = [$($extra:path),* $(,)?])?
        $(,)?
    ) => {
        $(#[$meta])*
        #[derive(
            Clone,
            Debug,
            PartialEq,
            $($($extra,)*)?
            serde::Serialize,
            serde::Deserialize,
            schemars::JsonSchema,
        )]
        pub struct $name {
            pub schema: String,
            #[serde(flatten)]
            pub event: $event,
        }

        impl $name {
            #[must_use]
            pub fn new(data: $data) -> Self {
                Self {
                    schema: $schema.into(),
                    event: $event::$variant(data),
                }
            }
        }
    };
    (
        $(#[$meta:meta])*
        pub struct $name:ident($event:ty),
        schema = $schema:expr
        $(, extra_derives = [$($extra:path),* $(,)?])?
        $(,)?
    ) => {
        $(#[$meta])*
        #[derive(
            Clone,
            Debug,
            PartialEq,
            $($($extra,)*)?
            serde::Serialize,
            serde::Deserialize,
            schemars::JsonSchema,
        )]
        pub struct $name {
            pub schema: String,
            #[serde(flatten)]
            pub event: $event,
        }

        impl $name {
            #[must_use]
            pub fn new(event: $event) -> Self {
                Self {
                    schema: $schema.into(),
                    event,
                }
            }
        }
    };
}

#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("invalid source metadata projection: {message}")]
    InvalidSourceMetadata { message: String },
    #[error("truncated JSONL record at line {line}: missing LF terminator")]
    TruncatedLine { line: u64 },
    #[error("malformed JSON at line {line}: {message}")]
    MalformedJson { line: u64, message: String },
    #[error("wrong schema at line {line}: expected {expected}, got {actual}")]
    WrongSchema {
        line: u64,
        expected: String,
        actual: String,
    },
    #[error("stream ended without a complete event")]
    MissingComplete,
    #[error("stream contains more than one complete event")]
    DuplicateComplete,
    #[error("stream contains more than one run event")]
    DuplicateRun,
    #[error("stream did not begin with run")]
    MissingRun,
    #[error("a run event appeared after result publication")]
    RunAfterResult,
    #[error("match and summary events cannot occur in one query stream")]
    MixedResultKinds,
    #[error("query result type {result_kind} is incompatible with run mode {mode}")]
    ResultModeMismatch { mode: String, result_kind: String },
    #[error("invalid corpus lifecycle: {message}")]
    InvalidCorpusLifecycle { message: String },
    #[error("definition event appeared after results")]
    DefinitionAfterResult,
    #[error("event appeared after complete")]
    EventAfterComplete,
    #[error("unknown event type {event_type:?} for schema {schema}")]
    UnknownEventType { schema: String, event_type: String },
}

/// Validate the terminal-state contract for a typed query event stream.
pub fn validate_query_stream<I>(events: I) -> Result<(), ProtocolError>
where
    I: IntoIterator,
    I::Item: std::borrow::Borrow<query::QueryEnvelope>,
{
    let mut saw_run = false;
    let mut complete = false;
    let mut result_kind = None;
    let mut run_mode = None;
    let mut run_corpus = None;
    let mut metadata_keys = Vec::new();
    for envelope in events {
        let envelope = std::borrow::Borrow::<query::QueryEnvelope>::borrow(&envelope);
        if envelope.schema != query::SCHEMA {
            return Err(ProtocolError::UnknownEventType {
                schema: envelope.schema.clone(),
                event_type: envelope.event.type_name().to_owned(),
            });
        }
        if complete {
            return if envelope.event.is_complete() {
                Err(ProtocolError::DuplicateComplete)
            } else {
                Err(ProtocolError::EventAfterComplete)
            };
        }
        match &envelope.event {
            query::QueryEvent::Run(run) if !saw_run => {
                validate_query_run_lifecycle(run)?;
                saw_run = true;
                metadata_keys = run.published_source_metadata.clone();
                run_mode = Some(run.mode);
                run_corpus = Some(run.corpus.clone());
            }
            query::QueryEvent::Run(_) if result_kind.is_some() => {
                return Err(ProtocolError::RunAfterResult);
            }
            query::QueryEvent::Run(_) => return Err(ProtocolError::DuplicateRun),
            _ if !saw_run => return Err(ProtocolError::MissingRun),
            query::QueryEvent::Match(record) => {
                validate_record_metadata(
                    "match",
                    record.source_metadata.as_deref(),
                    &metadata_keys,
                )?;

                validate_result_mode(run_mode.expect("run mode set"), "match")?;
                set_result_kind(&mut result_kind, "match")?;
            }
            query::QueryEvent::Summary(_) => {
                validate_result_mode(run_mode.expect("run mode set"), "summary")?;
                set_result_kind(&mut result_kind, "summary")?;
            }
            query::QueryEvent::Section(_) | query::QueryEvent::MetadataValue(_) => {
                validate_result_mode(run_mode.expect("run mode set"), "summary")?;
                set_result_kind(&mut result_kind, "summary")?;
            }
            query::QueryEvent::Document(record) => {
                validate_record_metadata(
                    "document",
                    record.source_metadata.as_deref(),
                    &metadata_keys,
                )?;
                validate_result_mode(run_mode.expect("run mode set"), "summary")?;
                set_result_kind(&mut result_kind, "summary")?;
            }
            query::QueryEvent::Definition(_) if result_kind.is_some() => {
                return Err(ProtocolError::DefinitionAfterResult);
            }
            query::QueryEvent::Definition(_) => {}
            query::QueryEvent::Complete(complete_event) => {
                validate_corpus_lifecycle(
                    run_corpus.as_ref().expect("run corpus set"),
                    &complete_event.corpus,
                    complete_event.coverage,
                    complete_event.termination,
                )?;
                validate_query_complete_lifecycle(
                    run_corpus.as_ref().expect("run corpus set"),
                    complete_event,
                )?;
                complete = true;
            }
        }
    }
    if !saw_run {
        Err(ProtocolError::MissingRun)
    } else if complete {
        Ok(())
    } else {
        Err(ProtocolError::MissingComplete)
    }
}

fn validate_record_metadata(
    record: &str,
    values: Option<&serde_json::Map<String, serde_json::Value>>,
    metadata_keys: &[String],
) -> Result<(), ProtocolError> {
    let conforms = match values {
        None => metadata_keys.is_empty(),
        Some(values) => {
            !metadata_keys.is_empty()
                && lingrep_core::corpus::SourceMetadataProjection::new(metadata_keys.to_vec())
                    .is_ok_and(|projection| projection.validate_output(values).is_ok())
        }
    };
    if conforms {
        Ok(())
    } else {
        Err(ProtocolError::InvalidSourceMetadata {
            message: format!(
                "{record} metadata does not conform to the run projection or exceeds 64 KiB"
            ),
        })
    }
}

fn validate_query_run_lifecycle(run: &query::QueryRun) -> Result<(), ProtocolError> {
    let projection =
        lingrep_core::corpus::SourceMetadataProjection::new(run.published_source_metadata.clone())
            .map_err(|error| ProtocolError::InvalidSourceMetadata {
                message: error.to_string(),
            })?;
    if projection.keys() != run.published_source_metadata
        || (run.mode == query::QueryMode::Summarize
            && projection
                .keys()
                .iter()
                .any(|key| !key.starts_with("@document.")))
    {
        return Err(ProtocolError::InvalidSourceMetadata {
            message: "run metadata fields must be sorted and unique, and summarize publishes only @document fields".into(),
        });
    }

    let inventory_is_valid = match &run.corpus {
        query::RunCorpus::Prepared { .. } => run.inventory.is_some(),
        query::RunCorpus::Direct { .. } | query::RunCorpus::Stdin { .. } => run.inventory.is_none(),
    };
    if inventory_is_valid {
        Ok(())
    } else {
        Err(ProtocolError::InvalidCorpusLifecycle {
            message: "run inventory availability does not match the corpus kind".into(),
        })
    }
}

fn validate_result_mode(mode: query::QueryMode, result_kind: &str) -> Result<(), ProtocolError> {
    let valid = matches!(
        (mode, result_kind),
        (query::QueryMode::Matches, "match") | (query::QueryMode::Summarize, "summary")
    );
    if valid {
        Ok(())
    } else {
        Err(ProtocolError::ResultModeMismatch {
            mode: match mode {
                query::QueryMode::Matches => "matches",
                query::QueryMode::Summarize => "summarize",
            }
            .into(),
            result_kind: result_kind.into(),
        })
    }
}

pub fn validate_corpus_lifecycle(
    run: &query::RunCorpus,
    complete: &query::CompleteCorpus,
    coverage: query::Coverage,
    termination: query::Termination,
) -> Result<(), ProtocolError> {
    use query::{CompleteCorpus, Coverage, DirectCompletion, RunCorpus, Termination};

    if !matches!(
        (coverage, termination),
        (Coverage::Full, Termination::Eof) | (Coverage::Prefix, Termination::ResultLimit)
    ) {
        return Err(ProtocolError::InvalidCorpusLifecycle {
            message: "coverage and termination must be full/eof or prefix/result_limit".into(),
        });
    }

    let valid = match (run, complete) {
        (
            RunCorpus::Prepared {
                source_identity: run_source,
                analysis_identity: run_analysis,
            },
            CompleteCorpus::Prepared {
                source_identity: complete_source,
                analysis_identity: complete_analysis,
            },
        ) => run_source == complete_source && run_analysis == complete_analysis,
        (RunCorpus::Direct { .. }, CompleteCorpus::Direct { completion }) => match completion {
            DirectCompletion::Known { .. } => {
                coverage == Coverage::Full && termination == Termination::Eof
            }
            DirectCompletion::PrefixUnavailable => {
                coverage == Coverage::Prefix && termination == Termination::ResultLimit
            }
        },
        (
            RunCorpus::Stdin {
                stream_id: run_stream,
            },
            CompleteCorpus::Stdin {
                stream_id: complete_stream,
                observed_content_digest,
            },
        ) => {
            run_stream == complete_stream
                && match (coverage, termination) {
                    (Coverage::Full, Termination::Eof) => observed_content_digest.is_some(),
                    (Coverage::Prefix, Termination::ResultLimit) => {
                        observed_content_digest.is_none()
                    }
                    _ => false,
                }
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(ProtocolError::InvalidCorpusLifecycle {
            message: "run and complete corpus descriptors disagree".into(),
        })
    }
}

fn validate_query_complete_lifecycle(
    run: &query::RunCorpus,
    complete: &query::QueryComplete,
) -> Result<(), ProtocolError> {
    use query::{Coverage, RunCorpus};

    let prefix_is_valid = match complete.coverage {
        Coverage::Full => complete.committed_prefix.is_none(),
        Coverage::Prefix => complete.committed_prefix.is_some(),
    };
    if !prefix_is_valid {
        return Err(ProtocolError::InvalidCorpusLifecycle {
            message: "full completion omits committed_prefix and prefix completion includes it"
                .into(),
        });
    }
    let inventory_is_valid = match (run, complete.coverage) {
        (RunCorpus::Prepared { .. }, _) => complete.inventory.is_some(),
        (RunCorpus::Direct { .. }, Coverage::Full) => complete.inventory.is_some(),
        (RunCorpus::Direct { .. }, Coverage::Prefix) | (RunCorpus::Stdin { .. }, _) => {
            complete.inventory.is_none()
        }
    };
    if inventory_is_valid {
        Ok(())
    } else {
        Err(ProtocolError::InvalidCorpusLifecycle {
            message: "inventory availability does not match the corpus lifecycle".into(),
        })
    }
}

fn set_result_kind(
    slot: &mut Option<&'static str>,
    next: &'static str,
) -> Result<(), ProtocolError> {
    match slot {
        Some(current) if *current != next => Err(ProtocolError::MixedResultKinds),
        Some(_) => Ok(()),
        None => {
            *slot = Some(next);
            Ok(())
        }
    }
}

/// Parse and validate a complete query JSONL stream without allowing a caller
/// to accidentally bypass schema or event-order checks.
pub fn validate_query_jsonl(bytes: &[u8]) -> Result<(), ProtocolError> {
    parse_query_jsonl(bytes).map(drop)
}

/// The events of a complete query JSONL stream that passes
/// `validate_query_stream`.
pub fn parse_query_jsonl(bytes: &[u8]) -> Result<Vec<query::QueryEnvelope>, ProtocolError> {
    let events = validate_jsonl(
        bytes,
        query::SCHEMA,
        &[
            "run",
            "definition",
            "match",
            "document",
            "section",
            "metadata_value",
            "summary",
            "complete",
        ],
        |line, value| {
            serde_json::from_value::<query::QueryEnvelope>(value)
                .map_err(|error| classify_json_error(line, error))
        },
    )?;
    validate_query_stream(&events)?;
    Ok(events)
}

/// Diagnostics are an independent JSONL stream: zero or more exact-schema
/// diagnostic envelopes, each framed by LF.
pub fn validate_diagnostic_jsonl(bytes: &[u8]) -> Result<(), ProtocolError> {
    validate_jsonl(bytes, diagnostic::SCHEMA, &["diagnostic"], |line, value| {
        serde_json::from_value::<diagnostic::DiagnosticEnvelope>(value)
            .map_err(|error| classify_json_error(line, error))
    })?;
    Ok(())
}

pub fn validate_jsonl<T>(
    bytes: &[u8],
    schema: &str,
    event_types: &[&str],
    parse: impl Fn(u64, serde_json::Value) -> Result<T, ProtocolError>,
) -> Result<Vec<T>, ProtocolError> {
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        return Err(ProtocolError::TruncatedLine {
            line: bytes.iter().filter(|byte| **byte == b'\n').count() as u64 + 1,
        });
    }
    let mut events = Vec::new();
    for (offset, raw) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
        let line = (offset + 1) as u64;
        let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
        if raw.is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_slice(raw).map_err(|error| ProtocolError::MalformedJson {
                line,
                message: error.to_string(),
            })?;
        let actual = value
            .get("schema")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if actual != schema {
            return Err(ProtocolError::WrongSchema {
                line,
                expected: schema.into(),
                actual: actual.into(),
            });
        }
        let event_type = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ProtocolError::MalformedJson {
                line,
                message: "missing string envelope type".into(),
            })?;
        if !event_types.contains(&event_type) {
            return Err(ProtocolError::UnknownEventType {
                schema: schema.into(),
                event_type: event_type.into(),
            });
        }
        events.push(parse(line, value)?);
    }
    Ok(events)
}

pub fn classify_json_error(line: u64, error: serde_json::Error) -> ProtocolError {
    ProtocolError::MalformedJson {
        line,
        message: error.to_string(),
    }
}
