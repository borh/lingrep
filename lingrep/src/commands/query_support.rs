//! Shared protocol and diagnostic mechanics for query-like commands.

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::sync::Arc;

use lingrep_core::execution::{
    CorpusSample, ExecutionError, ExecutionProgress, PolicySelection, Publication,
};
use lingrep_core::token_match::AttributeKey;
use rand::random;

use crate::catalog_input::{AuthoredDefinition, AuthoredDefinitionBody};
use crate::cli::{DiagnosticFormat, ExecutionCliConfig};
use crate::direct_source::{OversizedSentenceOmissionSummary, encode_digest};
use crate::error::{CliError, FailureCode};
use crate::output::sanitize_terminal;
use crate::protocol::OutputError;
use crate::protocol::diagnostic::{
    DiagnosticData, DiagnosticEnvelope, DiagnosticEvent, DiagnosticSeverity, DiagnosticStage,
};
use crate::protocol::query::{
    DefinitionBody, DefinitionData, ExecutionLimits, InventoryStats, MatchOrder, OverlapsReport,
    PatternMetadataRequest, PublishedProjection, QueryEnvelope, QueryEvent, QueryMode, QueryRun,
    QuerySelection, SampleReport, SourceSpan, SpanConvention, TemporaryStorageLimits,
    TokenAttributes, TokenEvidence, WordVectorsReport,
};
use crate::protocol::write_jsonl;
use crate::terminal::{PresentationProgress, RunStderr, TerminalArbiter};

use super::query_resolution::MatchingQuerySession;

/// Panics when `name` is not a canonical attribute key.
pub(crate) fn attribute_key(name: &str) -> AttributeKey {
    AttributeKey::new(name).expect("a canonical attribute key")
}

/// The sorted, deduplicated union of `base` and `extras`.
pub(crate) fn projection_keys(
    base: impl IntoIterator<Item = AttributeKey>,
    extras: impl IntoIterator<Item = AttributeKey>,
) -> Vec<AttributeKey> {
    base.into_iter()
        .chain(extras)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// `--trace-policy 0` requests only the run totals, which every run counts.
pub(crate) fn publication(selection: PolicySelection, trace_policy: Option<usize>) -> Publication {
    match trace_policy {
        Some(capacity) if capacity > 0 => Publication::from(selection).with_trace(capacity),
        _ => Publication::from(selection),
    }
}

/// Attaches `run_id` to an error from work done after the run record exists.
pub(crate) fn with_run_id<T>(
    run_id: String,
    body: impl FnOnce() -> Result<T, CliError>,
) -> Result<T, CliError> {
    body().map_err(|error| error.with_run_id(run_id, None))
}

/// The stderr progress callback shared by match-counting queries.
pub(crate) fn match_progress<S, W: Write>(
    progress: PresentationProgress<W>,
) -> impl FnMut(ExecutionProgress, &S) {
    move |snapshot: ExecutionProgress, _sink: &S| {
        let (sentences, matches) = (snapshot.sentences_matched, snapshot.matches_found);
        progress
            .snapshot(move || format!("matched {sentences} sentences, found {matches} matches"));
    }
}

/// Fields supplied by the query command. The session supplies the other
/// fields of the `run` record.
pub(crate) struct QueryRunFields {
    pub(crate) mode: QueryMode,
    pub(crate) selection: QuerySelection,
    pub(crate) catalog_fingerprint: String,
    pub(crate) definition_count: usize,
    pub(crate) word_vectors: Option<WordVectorsReport>,
    pub(crate) overlaps: crate::cli::OverlapsArg,
    pub(crate) sample: Option<CorpusSample>,
    pub(crate) pattern_metadata: Option<PatternMetadataRequest>,
    pub(crate) published_attributes: Vec<String>,
    pub(crate) published_source_metadata: Vec<String>,
    pub(crate) char_offsets: bool,
    pub(crate) requested_context: u64,
    pub(crate) requested_limit: Option<u64>,
    pub(crate) requested_top: Option<u64>,
    pub(crate) by_span: Option<String>,
}

pub(crate) fn query_run(
    session: &MatchingQuerySession,
    config: &ExecutionCliConfig,
    fields: QueryRunFields,
) -> QueryRun {
    QueryRun {
        pattern_metadata: fields.pattern_metadata,
        matcher_semantics_identity: lingrep_core::fsm::MATCHER_SEMANTICS_IDENTITY.to_owned(),
        run_id: session.run_id.clone(),
        mode: fields.mode,
        selection: Some(fields.selection),
        catalog_fingerprint: fields.catalog_fingerprint,
        definition_count: fields.definition_count as u64,
        analyzer: session.run.analyzer.clone(),
        corpus: session.lifecycle.run_corpus(),
        dictionary_identity: session.run.dictionary_identity.clone(),
        reader_identity: session.run.reader_identity.clone(),
        token_schema_identity: session.run.token_schema_identity.clone(),
        published_attributes: fields.published_attributes,
        published_source_metadata: fields.published_source_metadata,
        sample: session
            .run
            .block_sample_report
            .clone()
            .or_else(|| fields.sample.map(SampleReport::of)),
        overlaps: OverlapsReport::of(fields.overlaps.into()),
        word_vectors: fields.word_vectors,
        ordering: MatchOrder::CorpusSentenceStartEndPatternCapturesGraphBindingsTerm,
        span_convention: SpanConvention::HalfOpenToken,
        char_offsets: fields.char_offsets,
        requested_context: fields.requested_context,
        requested_limit: fields.requested_limit,
        requested_top: fields.requested_top,
        by_span: fields.by_span,
        sentence_exclusions: session.run.sentence_exclusions.clone(),
        execution_limits: protocol_execution_limits(config),
        temporary_storage_limits: TemporaryStorageLimits {
            max_temp_bytes: config.max_temp_bytes,
        },
        traversal_limits: session.run.traversal_limits.clone(),
        inventory: session.lifecycle.run_inventory(),
        worker_count: config.workers as u64,
    }
}

pub(crate) fn execution_output_error(error: OutputError) -> ExecutionError {
    let kind = match &error {
        OutputError::Io(error) => error.kind(),
        OutputError::Serialize(_) | OutputError::Protocol(_) => io::ErrorKind::InvalidData,
    };
    ExecutionError::Output {
        kind,
        message: error.to_string(),
    }
}

/// Writes one warning to the run's stderr: a `warning[code]:` line, or a
/// diagnostic record when `format` is JSON.
pub(crate) fn write_warning(
    stderr: &RunStderr,
    format: DiagnosticFormat,
    stage: DiagnosticStage,
    code: &str,
    message: String,
    run_id: Option<&str>,
    suggestions: Vec<String>,
) -> io::Result<()> {
    stderr.diagnostic(|writer| match format {
        DiagnosticFormat::Human => {
            writeln!(writer, "warning[{code}]: {}", sanitize_terminal(&message))
        }
        DiagnosticFormat::Json => write_jsonl(
            writer,
            &DiagnosticEnvelope::new(DiagnosticEvent::Diagnostic(DiagnosticData {
                run_id: run_id.map(str::to_owned),
                observed_input_digest: None,
                stage,
                severity: DiagnosticSeverity::Warning,
                code: code.to_owned(),
                message,
                suggestions,
                usage: None,
                retry: None,
                location: None,
                related_locations: Vec::new(),
            })),
        )
        .map_err(|error| match error {
            OutputError::Io(error) => error,
            error => io::Error::other(error),
        }),
    })
}

pub(crate) fn execution_output_io(error: io::Error) -> ExecutionError {
    ExecutionError::Output {
        kind: error.kind(),
        message: error.to_string(),
    }
}

pub(crate) fn publish_query_jsonl<W: Write>(
    writer: &mut W,
    event: &QueryEnvelope,
) -> Result<(), CliError> {
    write_jsonl(writer, event)
        .map_err(execution_output_error)
        .map_err(CliError::from)
}

pub(crate) fn publish_run_and_definitions<W: Write>(
    writer: &mut W,
    run: &QueryEnvelope,
    descriptors: &[AuthoredDefinition],
) -> Result<(), CliError> {
    publish_query_jsonl(writer, run)?;
    for descriptor in descriptors {
        publish_query_jsonl(
            writer,
            &QueryEnvelope::new(QueryEvent::Definition(DefinitionData {
                name: descriptor.name.clone(),
                catalog_ordinal: descriptor.catalog_ordinal,
                body: match &descriptor.body {
                    AuthoredDefinitionBody::Pattern { expression } => DefinitionBody::Pattern {
                        expression: expression.clone(),
                    },
                    AuthoredDefinitionBody::Lexicon { by, member_count } => {
                        DefinitionBody::Lexicon {
                            by: by.clone(),
                            member_count: *member_count,
                        }
                    }
                },
                metadata: descriptor.metadata.clone(),
                source_file: descriptor.source_file.clone(),
                source_span: SourceSpan {
                    start: descriptor.source_span.start,
                    end: descriptor.source_span.end,
                },
            })),
        )?;
    }
    Ok(())
}

pub(crate) fn build_worker_pool(workers: usize) -> Result<Arc<rayon::ThreadPool>, CliError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(workers)
        .build()
        .map(Arc::new)
        .map_err(|error| CliError::CommandFailure {
            code: FailureCode::Io,
            message: format!("failed to create worker pool: {error}"),
        })
}

/// How a run ends once its matching pass returned.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finished<T> {
    Cancelled,
    Publish(T),
}

/// Ends a run in one order: `validate` the corpus lifecycle, `finalize` the
/// mode's output from the validated facts, claim completion against
/// cancellation, then fail when `omissions` reports skipped oversized
/// sentences. `finalize` returns `None` when cancellation interrupted it.
/// A failure at any step skips every later step.
pub(crate) fn finish_run<V, T>(
    terminal: &TerminalArbiter,
    validate: impl FnOnce() -> Result<V, CliError>,
    finalize: impl FnOnce(&V) -> Result<Option<T>, CliError>,
    omissions: impl FnOnce() -> Option<OversizedSentenceOmissionSummary>,
) -> Result<Finished<(V, T)>, CliError> {
    finish_run_with_claim(
        || terminal.try_claim_completion(),
        validate,
        finalize,
        omissions,
    )
}

pub(super) fn finish_run_with_claim<V, T>(
    claim: impl FnOnce() -> bool,
    validate: impl FnOnce() -> Result<V, CliError>,
    finalize: impl FnOnce(&V) -> Result<Option<T>, CliError>,
    omissions: impl FnOnce() -> Option<OversizedSentenceOmissionSummary>,
) -> Result<Finished<(V, T)>, CliError> {
    let validated = validate()?;
    let Some(finalized) = finalize(&validated)? else {
        return Ok(Finished::Cancelled);
    };
    if !claim() {
        return Ok(Finished::Cancelled);
    }
    if let Some(summary) = omissions() {
        return Err(oversized_omissions_error(summary));
    }
    Ok(Finished::Publish((validated, finalized)))
}

fn oversized_omissions_error(summary: OversizedSentenceOmissionSummary) -> CliError {
    CliError::OversizedSentencesSkipped {
        count: summary.count,
        first_source_name: summary.first_source_name,
        first_ordinal: summary.first_ordinal,
        first_actual: summary.first_actual,
        limit: summary.limit,
    }
}

pub(crate) fn token_evidence(
    tokens: &(impl lingrep_core::token_match::TokenSequence + ?Sized),
    range: std::ops::Range<usize>,
    projection: &PublishedProjection,
) -> Vec<TokenEvidence> {
    range
        .map(|index| TokenEvidence {
            index: index as u64,
            attributes: TokenAttributes::from_sequence_projected(tokens, index, projection),
        })
        .collect()
}

pub(crate) fn protocol_inventory(
    inventory: lingrep_core::corpus::InventoryStats,
) -> InventoryStats {
    InventoryStats {
        documents: inventory.documents,
        distinct_targets: inventory.distinct_targets,
        alias_documents: inventory.alias_documents,
        max_target_multiplicity: inventory.max_target_multiplicity,
        external_targets: inventory.external_targets,
    }
}

pub(crate) fn protocol_execution_limits(config: &ExecutionCliConfig) -> ExecutionLimits {
    ExecutionLimits {
        max_sentence_bytes: config.limits.max_sentence_bytes as u64,
        max_stage_sentences: config.limits.max_stage_sentences as u64,
        max_stage_input_bytes: config.limits.max_stage_input_bytes as u64,
        max_tokenized_bytes: config.limits.max_tokenized_bytes as u64,
    }
}

#[cfg(test)]
pub(crate) fn token_schema_mismatch(
    analyzer: &lingrep_corpus::AnalyzerRecord,
    recorded: &[u8; 32],
) -> Option<String> {
    let current = *analyzer.declared_token_schema()?.digest().as_bytes();
    token_schema_digest_mismatch(recorded, &current)
}

fn token_schema_digest_mismatch(recorded: &[u8; 32], current: &[u8; 32]) -> Option<String> {
    if recorded == current {
        return None;
    }
    Some(format!(
        "prepared artifact stores tokens built under token schema {}, and this build produces \
         {}. Its attribute set or value-kind mapping has changed, so results describe the \
         tokens the artifact was built with rather than the ones this build would compute. \
         Rebuild it with `corpus build` to compare like with like",
        encode_digest(recorded),
        encode_digest(current),
    ))
}

pub(crate) fn write_token_schema_notice(
    analyzer: &lingrep_corpus::AnalyzerRecord,
    inputs: &lingrep_corpus::AnalysisInputs,
    stored: &lingrep_core::token_match::TokenSchema,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    let mut expected = analyzer.declared_token_schema();
    let normalization = match analyzer.normalization.as_str() {
        "none" => Some(lingrep_core::analysis::NormalizationPolicy::None),
        "nfc" => Some(lingrep_core::analysis::NormalizationPolicy::Nfc),
        _ => None,
    };
    if let Some(normalization) = normalization {
        let is_tei = [
            lingrep_core::corpus::CorpusReadConfig::Tei,
            lingrep_core::corpus::CorpusReadConfig::SoranohaTei,
        ]
        .iter()
        .any(|reader| {
            lingrep_corpus::ReaderIdentity::derive(reader, normalization) == inputs.reader()
        });
        if is_tei {
            expected = expected
                .and_then(|schema| lingrep_core::corpus::tei::annotated_schema(&schema).ok());
        }
    }
    let Some(message) = expected.and_then(|schema| {
        if schema
            .attributes()
            .iter()
            .all(|attribute| stored.attributes().contains(attribute))
        {
            return None;
        }
        token_schema_digest_mismatch(inputs.token_schema().as_bytes(), schema.digest().as_bytes())
    }) else {
        return Ok(());
    };
    write_warning(
        &config.stderr,
        config.diagnostic_format,
        DiagnosticStage::Input,
        "featurization_policy_mismatch",
        message,
        None,
        Vec::new(),
    )
    .map_err(CliError::Io)
}

pub(crate) fn write_binding_notice(
    matcher: &lingrep_core::fsm::CompiledCatalog,
    dictionary_path: &str,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    let Some(message) = crate::dictionary_binding::binding_mismatch(matcher, dictionary_path)
    else {
        return Ok(());
    };
    write_warning(
        &config.stderr,
        config.diagnostic_format,
        DiagnosticStage::Catalog,
        "dictionary_binding_mismatch",
        message,
        None,
        Vec::new(),
    )
    .map_err(CliError::Io)
}

pub(crate) fn write_vectors_notice(
    catalog: &crate::catalog_input::LoadedCatalog,
    config: &ExecutionCliConfig,
) -> Result<(), CliError> {
    let Some((code, message)) = catalog.vectors.as_ref().and_then(|loaded| {
        crate::word_vectors::binding_notice(&catalog.output.matcher, loaded, catalog.authored_file)
    }) else {
        return Ok(());
    };
    write_warning(
        &config.stderr,
        config.diagnostic_format,
        DiagnosticStage::Catalog,
        code,
        message,
        None,
        Vec::new(),
    )
    .map_err(CliError::Io)
}

pub(crate) fn word_vectors_report(
    catalog: &crate::catalog_input::LoadedCatalog,
) -> Option<crate::protocol::query::WordVectorsReport> {
    let loaded = catalog.vectors.as_ref()?;
    Some(crate::protocol::query::WordVectorsReport {
        path: loaded.path.display().to_string(),
        blake3: loaded.blake3.to_string(),
        provenance: loaded.provenance.clone(),
        near: catalog
            .output
            .matcher
            .near_tests()
            .iter()
            .map(|test| crate::protocol::query::NearReport {
                word: test.word.to_string(),
                threshold: test.threshold.to_string(),
                value_count: test.values.len() as u64,
            })
            .collect(),
    })
}

pub(crate) fn random_id() -> String {
    format!("{:032x}", random::<u128>())
}

pub(crate) fn resolve_query_sample(
    sample_args: &crate::cli::SampleArgs,
    cache: bool,
    output: crate::presentation::OutputMode,
    mode: crate::protocol::query::QueryMode,
) -> Result<Option<lingrep_core::execution::CorpusSample>, CliError> {
    use crate::presentation::OutputMode;
    use crate::protocol::query::QueryMode;
    let sample = sample_args.resolve().map_err(CliError::InvalidArgs)?;
    if sample.is_some() && cache {
        return Err(CliError::InvalidArgs(
            "--sample cannot be combined with --cache: the artifact would name a \
             fraction of the corpus as the whole of it. Sample a direct run, or \
             build the artifact first and sample the query against it."
                .to_owned(),
        ));
    }
    if sample.is_some() && output == OutputMode::Tsv {
        let message = match mode {
            QueryMode::Matches => {
                "--sample cannot be combined with --tsv: `lingrep.matches-tsv/v1` \
             has no run record, so a sampled run would publish a fraction of \
             the matches as if it were all of them. Use JSONL, whose `run` \
             record declares the sample."
                    .to_owned()
            }
            QueryMode::Summarize => {
                "--sample cannot be combined with --tsv: `lingrep.summarize-tsv/v1` \
             has no run record, so a sampled count would be published as if it \
             were a census. Use JSONL, whose `run` record declares the sample."
                    .to_owned()
            }
        };
        return Err(CliError::InvalidArgs(message));
    }
    Ok(sample)
}

/// How long a cancelled child may take to exit before it is killed.
const CHILD_CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
const CHILD_POLL: std::time::Duration = std::time::Duration::from_millis(25);

/// Waits for a `ling` child. On cancellation the child is sent SIGTERM, which
/// `ling` handles as a cancellation, and is killed only if it outlives
/// [`CHILD_CANCEL_GRACE`].
pub(super) fn wait_for_child(
    child: &mut std::process::Child,
    terminal: &crate::terminal::TerminalArbiter,
) -> Result<super::CommandOutcome, crate::error::CliError> {
    use super::CommandOutcome;

    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if terminal.cancellation().is_cancelled() {
            #[cfg(unix)]
            if let Ok(pid) = i32::try_from(child.id()) {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGTERM,
                );
            }
            let deadline = std::time::Instant::now() + CHILD_CANCEL_GRACE;
            while child.try_wait()?.is_none() {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    child.wait()?;
                    break;
                }
                std::thread::sleep(CHILD_POLL);
            }
            return Ok(CommandOutcome::Cancelled);
        }
        std::thread::sleep(CHILD_POLL);
    };
    Ok(if terminal.cancellation().is_cancelled() {
        CommandOutcome::Cancelled
    } else if status.success() {
        CommandOutcome::Success
    } else if status.code() == Some(2) {
        CommandOutcome::Rejected
    } else {
        CommandOutcome::Failure
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn omission() -> OversizedSentenceOmissionSummary {
        OversizedSentenceOmissionSummary {
            count: 2,
            first_source_name: "00027.md".into(),
            first_ordinal: 7,
            first_actual: 187_965,
            limit: 65_536,
        }
    }

    #[test]
    fn validation_failure_skips_finalization_and_the_omission_read() {
        let terminal = TerminalArbiter::new();
        let omission_read = Cell::new(false);

        let error = finish_run(
            &terminal,
            || Err::<(), CliError>(CliError::Execution(ExecutionError::InventoryMismatch)),
            |()| -> Result<Option<()>, CliError> {
                panic!("a failed validation must not finalize")
            },
            || {
                omission_read.set(true);
                None
            },
        )
        .unwrap_err();

        assert!(matches!(
            error,
            CliError::Execution(ExecutionError::InventoryMismatch)
        ));
        assert!(!omission_read.get());
        assert!(terminal.try_claim_completion());
    }

    #[test]
    fn cancellation_after_validation_wins_over_an_omission() {
        let terminal = TerminalArbiter::new();

        let outcome = finish_run(
            &terminal,
            || Ok("validated"),
            |_| {
                assert!(terminal.try_cancel(1));
                Ok(Some("finalized"))
            },
            || Some(omission()),
        )
        .unwrap();

        assert_eq!(outcome, Finished::Cancelled);
    }

    #[test]
    fn cancelled_finalization_leaves_completion_unclaimed() {
        let terminal = TerminalArbiter::new();

        let outcome = finish_run(
            &terminal,
            || Ok("validated"),
            |_| Ok(None::<()>),
            || panic!("a cancelled finalization must not read omission stats"),
        )
        .unwrap();

        assert_eq!(outcome, Finished::Cancelled);
        assert!(terminal.try_claim_completion());
    }

    #[test]
    fn omission_fails_the_run_after_the_completion_claim() {
        let terminal = TerminalArbiter::new();

        let error = finish_run(
            &terminal,
            || Ok("validated"),
            |_| Ok(Some("finalized")),
            || Some(omission()),
        )
        .unwrap_err();

        assert!(matches!(
            error,
            CliError::OversizedSentencesSkipped { count: 2, .. }
        ));
        assert!(!terminal.try_cancel(1));
    }

    #[test]
    fn a_complete_run_publishes_the_validated_and_finalized_values() {
        let terminal = TerminalArbiter::new();

        let outcome = finish_run(
            &terminal,
            || Ok("validated"),
            |validated| Ok(Some(format!("{validated} then finalized"))),
            || None,
        )
        .unwrap();

        assert_eq!(
            outcome,
            Finished::Publish(("validated", "validated then finalized".to_owned()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_child_exits_through_its_own_signal_handler() {
        use std::io::BufRead;
        use std::process::{Command, Stdio};

        let mut child = Command::new("sh")
            .args([
                "-c",
                "trap 'exit 7' TERM; echo ready; while :; do sleep 0.05; done",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let terminal = TerminalArbiter::new();
        assert!(terminal.try_cancel(signal_hook::consts::SIGINT));

        let outcome = wait_for_child(&mut child, &terminal).unwrap();

        assert_eq!(outcome, crate::commands::CommandOutcome::Cancelled);
        assert_eq!(child.wait().unwrap().code(), Some(7));
    }
}
