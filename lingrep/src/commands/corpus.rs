//! Live and stored corpus inventory commands.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use lingrep_cli_common::SafeText;
use lingrep_core::analysis::{
    AnalyzedInput, AnalyzerSession, InputUnitId, SegmentationMode, TextUnit, TextUnitKind,
};
use lingrep_core::corpus::{
    AdmittedCorpus, AdmittedCorpusEvent, CorpusDiscovery, CorpusFormat, CorpusReadConfig,
    DiscoveryError, DiscoveryReport, MarkdownReaderConfig, SourceDocument, resolve_input_format,
};
use lingrep_core::execution::{CancellationFlag, ExecutionError};
use lingrep_core::spill::TempBudget;
use lingrep_core::token_match::{BoundProjection, TokenSchema};
use lingrep_corpus::build_window::{BuildEntry, read_build_window, replay_build_window};
use lingrep_corpus::{
    AnalysisIdentity, AnalysisInputs, BuildConfig, BuildOutcome, CorpusArtifact, CorpusBuilder,
    DictionaryFingerprint, ObservedSources, ReaderIdentity, ReadingSidecarWriter, Realization,
    RealizationRequest, SiblingScan, SourceObservation, TokenSchemaIdentity, TrustClass,
    artifact_bytes, canonical_artifact_path, derive_analysis_identity,
};

use super::CommandOutcome;
use super::query_support::{execution_output_error, protocol_inventory, random_id, with_run_id};
use crate::analyzer_selection::InputAnalyzer;
use crate::cli::{
    CorpusBuildArgs, CorpusInspectArgs, CorpusRenderArgs, CorpusSourcesArgs, ExecutionCliConfig,
};
use crate::direct_source::{encode_digest, execution_discovery_error};
use crate::error::CliError;
use crate::output::{SourceTsvRow, write_source_tsv};
use crate::prepared_source::{PreparedBuildEvents, corpus_format_for_validated_root};
use crate::presentation::{OutputMode, ResultDelivery};
use crate::protocol::query::{Coverage, Termination, TraversalLimits};
use crate::protocol::sources::{
    AggregateState, ArtifactVerification, ComponentVerification, SourceData, SourcesComplete,
    SourcesEnvelope, SourcesEvent, SourcesKind, SourcesRun, TraversalHighWater,
};
use crate::protocol::{write_jsonl, write_jsonl_buffered};
use crate::standoff::StandoffLabels;
use crate::terminal::{PresentationProgress, TerminalArbiter};

/// Stream the bounded ordered inventory admitted from a live filesystem root.
pub fn run_sources(
    args: &CorpusSourcesArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    let stdout = io::stdout();
    let mut writer = io::BufWriter::with_capacity(256 * 1024, stdout.lock());
    let outcome = run_sources_to(args, config, terminal, output, &mut writer)?;
    writer.flush().map_err(CliError::stdout)?;
    Ok(outcome)
}

/// Stream one admitted source into all immutable prepared artifact projections.
pub fn run_build(
    args: &CorpusBuildArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    if let Some(name) = &args.name {
        crate::corpus_store::history_path(name)?;
    }
    let markdown = args.markdown.resolve().map_err(CliError::InvalidArgs)?;
    let request = BuildRequest {
        root: args.root.clone(),
        output: args.output.clone(),
        dict_path: args.dict_path.clone(),
        markdown,
        input_format: args.input_format,
        token_labels: args.token_labels.clone(),
    };
    let Some(artifact) = ensure_artifact(
        &request,
        config,
        terminal,
        true,
        PublicationRole::RunCompletion,
        output,
    )?
    else {
        return Ok(CommandOutcome::Cancelled);
    };
    let artifact = artifact.into_path();
    if let Some(name) = &args.name {
        let definition = crate::corpus_store::Entry::of_build(args)?;
        crate::corpus_store::record(name, Some(&definition), &artifact)?;
    }
    let runtime = tokio::runtime::Runtime::new().map_err(CliError::Io)?;
    runtime.block_on(report_artifact(artifact, output))
}

pub fn run_name(args: &crate::cli::CorpusNameArgs) -> Result<CommandOutcome, CliError> {
    crate::corpus_store::record(&args.name, None, &args.artifact)?;
    Ok(CommandOutcome::Success)
}

pub fn run_render(
    args: &CorpusRenderArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<CommandOutcome, CliError> {
    let sidecar_error = CliError::from;
    let markdown = args
        .markdown
        .resolve()
        .map_err(CliError::InvalidArgs)?
        .with_max_frontmatter_bytes(config.limits.max_stage_input_bytes);
    let artifact = CorpusArtifact::open(&args.artifact)?;
    let pool = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(config.workers)
            .build()
            .map_err(|error| CliError::Corpus(format!("failed to create worker pool: {error}")))?,
    );
    let writer = ReadingSidecarWriter::new(&artifact, markdown.clone(), &args.output)
        .map_err(sidecar_error)?
        .with_pool(pool);
    let progress = PresentationProgress::stderr(
        &config.stderr,
        config.progress,
        OutputMode::Human,
        ResultDelivery::Deferred,
    );
    let mut paths = std::collections::HashMap::new();
    let Some(observed) = observe_root(
        &args.source_root,
        config,
        &CorpusReadConfig::new(CorpusFormat::Markdown, markdown),
        terminal.cancellation(),
        &progress,
        &mut |document| {
            paths.insert(document.logical_name, document.path);
        },
    )?
    else {
        return Ok(CommandOutcome::Cancelled);
    };
    let read_source = |name: &str| {
        let path = paths.get(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{name} is not in the source tree"),
            )
        })?;
        std::fs::read(path)
    };
    let runtime = tokio::runtime::Runtime::new().map_err(CliError::Io)?;
    let staged =
        match runtime.block_on(writer.write(&observed, read_source, terminal.cancellation())) {
            Ok(staged) => staged,
            Err(_) if terminal.cancellation().is_cancelled() => {
                return Ok(CommandOutcome::Cancelled);
            }
            Err(error) => return Err(sidecar_error(error)),
        };
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    let stats = staged
        .publish()
        .map_err(|error| CliError::from(error).at_path(&args.output))?;
    let stdout = io::stdout();
    let mut writer = stdout.lock();
    writeln!(
        writer,
        "reading sidecar: {}",
        SafeText::from_untrusted(&args.output.display().to_string())
    )
    .map_err(CliError::stdout)?;
    writeln!(
        writer,
        "{} document(s), {} sentence(s), {} mapped in full, {} without mapped text, {} byte(s)",
        stats.documents,
        stats.sentences,
        stats.sentences_rendered_in_full,
        stats.sentences_without_rendered_text,
        stats.bytes
    )
    .map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

/// Whether publishing the artifact is the run's own terminating act.
///
/// [`TerminalArbiter::try_claim_completion`](crate::terminal::TerminalArbiter::try_claim_completion)
/// is a one-shot latch: it exists to make completion and a signal mutually
/// exclusive, so exactly one of them decides the exit status. A run therefore
/// has one completion to claim, and it belongs to whatever the run's last act
/// is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PublicationRole {
    /// `corpus build`: publishing the artifact *is* the run's completion.
    RunCompletion,
    /// A query preparing its own corpus: publishing is an intermediate commit
    /// and the run still owes an answer. Claiming the terminal here would
    /// spend the run's one completion on the artifact, leaving the answer with
    /// nothing to claim — which reports the query as cancelled, prints
    /// nothing, and exits non-zero.
    IntermediateCommit,
}

pub(crate) struct BuildRequest {
    pub root: PathBuf,
    pub output: Option<PathBuf>,
    pub dict_path: Option<PathBuf>,
    pub markdown: MarkdownReaderConfig,
    pub input_format: Option<CorpusFormat>,
    pub token_labels: Option<String>,
}

/// Resolves the prepared artifact for one request, building it when asked.
///
/// Returns the artifact and whether it was reused or published by this call.
/// `Ok(None)` means either the run was cancelled, or `create` was false and no
/// matching artifact exists — which the caller distinguishes by asking the
/// terminal, because only one of the two is a reason to stop.
pub(crate) fn ensure_artifact(
    request: &BuildRequest,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    create: bool,
    role: PublicationRole,
    output: OutputMode,
) -> Result<Option<EnsuredArtifact>, CliError> {
    let args = request;
    let progress = PresentationProgress::stderr(
        &config.stderr,
        config.progress,
        output,
        ResultDelivery::Deferred,
    );
    let root = request.root.as_path();
    let BuildInputs {
        validated,
        reader_config,
        resolved_analyzer,
        analysis,
        analyzer_record,
        schema,
        mut labels,
    } = resolve_build_inputs(request, config, terminal)?;
    let resolved = resolve_destination(
        args.output.as_deref(),
        root,
        config,
        &reader_config,
        terminal,
        &analysis,
        &analyzer_record,
        &progress,
    )?;
    let (destination, expected_analysis) = match resolved {
        None => return Ok(None),
        // Nothing to build: an artifact of this exact identity already sits
        // beside the source.
        Some(Destination::Reuse(path)) => return Ok(Some(EnsuredArtifact::Reused(path))),
        Some(Destination::Fresh { path, expected }) => (path, expected),
    };
    if !create {
        return Ok(None);
    }
    let dictionary_digest = resolved_analyzer.resource_identity();
    let projection = schema
        .bind_projection(schema.keys().iter().cloned())
        .map_err(CliError::corpus)?;
    let base_schema = resolved_analyzer.schema();
    let analyzer_projection = if labels.is_some() {
        base_schema
            .bind_projection(base_schema.keys().iter().cloned())
            .map_err(CliError::corpus)?
    } else {
        projection.clone()
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(config.adapter_workers.map_or(config.workers, |workers| {
            workers.min(config.limits.max_stage_sentences)
        }))
        .build()
        .map_err(|error| CliError::Corpus(format!("failed to create worker pool: {error}")))?;
    let analyzer = resolved_analyzer.into_native_plan();
    let sentence_limit = config.limits.max_sentence_bytes;
    let mut session = analyzer
        .as_ref()
        .map(|analyzer| analyzer.create_lanes(config.workers, &pool));
    let mut builder = CorpusBuilder::begin_with_schema(
        BuildConfig {
            analysis,
            analyzer: analyzer_record,
            dictionary: DictionaryFingerprint::from_bytes(dictionary_digest),
            trust: TrustClass::LocallyExecuted,
            temp_budget: Arc::new(TempBudget::new(config.max_temp_bytes)),
            sentence_metadata_keys: reader_config
                .format()
                .sentence_metadata_keys()
                .iter()
                .map(|key| (*key).to_owned())
                .collect(),
        },
        &destination,
        schema,
    )?;
    let observation = builder.source_observation();
    let events = PreparedBuildEvents::new(
        validated,
        reader_config,
        config.limits.max_input_record_bytes,
        observation,
        &config.traversal,
    )
    .map_err(|error| execution_discovery_error(&error))?;
    let mut admitted = AdmittedCorpus::new(events);

    // Read a bounded window of events, analyze the whole window across lanes,
    // then replay it into the builder in exactly the order it was read.
    //
    // The two halves are separated because only one of them parallelizes:
    // analysis is per-sentence and independent, while every builder call is
    // ordered — a document must register before its sentences, and each
    // sentence's stored location is assigned as it is pushed. Buffering the
    // reader's *interleaving* rather than just its events is what keeps the
    // replay faithful: a drained source registers exactly where it did before.
    //
    // Bound metadata and structural events as well as text, including a run
    // of empty divisions. Shared active division metadata remains bounded by
    // admission independently of this window.
    //
    // Reading, analysis and replay each run on their own thread, one window
    // apart. Neither channel has a buffer, so at most three windows are
    // resident: one read, one analyzed and one being replayed.
    let completed = std::thread::scope(|scope| -> Result<bool, CliError> {
        let (window_sender, read_windows) = std::sync::mpsc::sync_channel::<Vec<BuildEntry>>(0);
        let (sender, windows) =
            std::sync::mpsc::sync_channel::<(Vec<BuildEntry>, Vec<AnalyzedInput>)>(0);
        let admitted = &mut admitted;
        let reader = std::thread::Builder::new()
            .name("lingrep-read".to_owned())
            .spawn_scoped(scope, move || -> Result<bool, CliError> {
                let mut held = None;
                let mut reached_end = false;
                while !reached_end {
                    if terminal.cancellation().is_cancelled() {
                        return Ok(false);
                    }
                    let mut window = Vec::new();
                    reached_end = read_build_window(
                        &mut window,
                        &mut held,
                        config.limits.max_stage_sentences,
                        config.limits.max_stage_input_bytes,
                        || {
                            let event = admitted.next().transpose().map_err(build_input_error)?;
                            let documents = admitted.events_mut().take_documents();
                            Ok((documents, event))
                        },
                        build_input_error,
                    )?;
                    // A closed channel means a later stage failed; its error
                    // is the one returned.
                    if window_sender.send(window).is_err() {
                        break;
                    }
                }
                Ok(true)
            })
            .map_err(CliError::Io)?;
        let builder = &mut builder;
        let labels = &mut labels;
        let progress = &progress;
        let projection = &projection;
        let replay = std::thread::Builder::new()
            .name("lingrep-replay".to_owned())
            .spawn_scoped(scope, move || -> Result<(), CliError> {
                let mut active_physical = None;
                let mut stored_sentences = 0_u64;
                for (mut window, analyzed) in windows {
                    let mut analyzed = analyzed.into_iter();
                    replay_build_window(
                        builder,
                        &mut window,
                        &mut active_physical,
                        CliError::from,
                        || Ok(()),
                        |builder, event| {
                            let sentence = event.sentence();
                            let mut analyzed_sentence = sentence
                                .filter(|sentence| sentence.words.is_none())
                                .and_then(|_| analyzed.next());
                            if config.segmentation == SegmentationMode::Analyzer
                                && let (Some(sentence), Some(analyzed)) =
                                    (sentence, analyzed_sentence.take())
                            {
                                stored_sentences += analyzed.sentences().len() as u64;
                                builder.push_segmented_input(sentence, analyzed, projection)?;
                                return Ok(());
                            }
                            let bound_words = sentence.and_then(|sentence| sentence.words.clone());
                            let pending = builder.push_corpus_event(&event)?;
                            if sentence.is_some() {
                                stored_sentences += 1;
                            }
                            match (pending, analyzed_sentence, sentence.zip(bound_words)) {
                                (Some(pending), Some(mut analyzed), _) => {
                                    if let Some(labels) = labels.as_mut() {
                                        let words = labels.project(
                                            pending.location().document_ordinal,
                                            analyzed.input().text(),
                                            analyzed.sentences()[0].words(),
                                            projection,
                                            config.limits.max_tokenized_bytes,
                                        )?;
                                        analyzed = analyzed
                                            .with_word_projection(words)
                                            .map_err(CliError::corpus)?;
                                    }
                                    pending.push_analyzed_sentence(analyzed, projection)?;
                                }
                                (Some(pending), None, Some((sentence, mut words))) => {
                                    if let Some(labels) = labels.as_mut() {
                                        words = labels.project(
                                            pending.location().document_ordinal,
                                            &sentence.text,
                                            &words,
                                            projection,
                                            config.limits.max_tokenized_bytes,
                                        )?;
                                    }
                                    pending.push_bound_sentence(words, projection)?;
                                }
                                _ => {}
                            }
                            Ok(())
                        },
                    )?;
                    progress.snapshot(move || {
                        format!("build pass: stored {stored_sentences} sentences")
                    });
                }
                Ok(())
            })
            .map_err(CliError::Io)?;

        let analysis = (|| -> Result<bool, CliError> {
            // Owned here so that returning closes both channels.
            let (read_windows, sender) = (read_windows, sender);
            let mut active_physical: Option<SourceDocument> = None;
            for window in read_windows {
                let analyzed = match session.as_mut() {
                    Some(session) => match analyze_window(
                        &window,
                        active_physical.as_ref(),
                        session,
                        &analyzer_projection,
                        config,
                        sentence_limit,
                    ) {
                        Ok(analyzed) => analyzed,
                        Err(_) if terminal.cancellation().is_cancelled() => return Ok(false),
                        Err(error) => return Err(error),
                    },
                    None => Vec::new(),
                };
                if let Some(document) = window
                    .iter()
                    .filter_map(|(documents, _)| documents.last())
                    .next_back()
                {
                    active_physical = Some(document.clone());
                }
                if sender.send((window, analyzed)).is_err() {
                    break;
                }
            }
            Ok(true)
        })();
        // Each stage is behind the one feeding it, so the error of the later
        // stage is the earlier one in input order.
        replay
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        let analyzed_to_end = analysis?;
        let read_to_end = reader
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        Ok(analyzed_to_end && read_to_end)
    })?;
    if !completed {
        return Ok(None);
    }
    progress.finish();
    if terminal.cancellation().is_cancelled() {
        return Ok(None);
    }
    // Before publication, and on stderr regardless of `--progress`: this is not
    // progress, it is a statement that the artifact about to be written is not
    // a faithful copy of its source.
    let (events, _) = admitted.into_parts();
    let discovery = events
        .into_discovery_report()
        .ok_or_else(|| CliError::Corpus("prepared discovery did not reach clean EOF".into()))?;
    if let Some(session) = session.as_mut()
        && let Err(error) = session.finish()
    {
        if terminal.cancellation().is_cancelled() {
            return Ok(None);
        }
        return Err(error.into());
    }
    let alignment = labels.map(StandoffLabels::finish).transpose()?;
    let artifact = builder.finish_guarded_with_expected(
        discovery,
        expected_analysis,
        || !terminal.cancellation().is_cancelled(),
        || match role {
            PublicationRole::RunCompletion => terminal.try_claim_completion(),
            // Check cancellation before the rename. Keep completion
            // available to the command that will return the result.
            PublicationRole::IntermediateCommit => !terminal.cancellation().is_cancelled(),
        },
    )?;
    if artifact.is_none() {
        return Ok(None);
    }
    if let Some(alignment) = alignment {
        let _ = config.stderr.diagnostic(|stderr| {
            writeln!(
                stderr,
                "token labels: {} matched, {} partial, {} unmatched",
                alignment.matched, alignment.partial, alignment.unmatched,
            )
        });
    }
    Ok(Some(EnsuredArtifact::Prepared(destination)))
}

/// The analysis inputs `corpus build` derives for one request, before it
/// reads the source.
pub(crate) struct BuildInputs {
    pub validated: lingrep_core::corpus::ValidatedCorpusRoot,
    pub reader_config: CorpusReadConfig,
    pub resolved_analyzer: crate::analyzer_selection::ResolvedInputAnalyzer,
    pub analysis: AnalysisInputs,
    pub analyzer_record: lingrep_corpus::AnalyzerRecord,
    pub schema: TokenSchema,
    pub labels: Option<StandoffLabels>,
}

pub(super) fn validate_build_root(
    root: &Path,
    override_format: Option<CorpusFormat>,
    config: &ExecutionCliConfig,
) -> Result<(lingrep_core::corpus::ValidatedCorpusRoot, CorpusFormat), CliError> {
    if root == Path::new("-") {
        return Err(CliError::InvalidArgs(
            "corpus build requires a filesystem ROOT; stdin is unsupported".into(),
        ));
    }
    let validated = CorpusDiscovery::validate_root(root, config.traversal.clone())
        .map_err(|error| execution_discovery_error(&error))?;
    let format = corpus_format_for_validated_root(root, validated.is_directory(), override_format);
    crate::cli::validate_format_root(format, Some(root), false).map_err(CliError::InvalidArgs)?;
    Ok((validated, format))
}

/// Validates the root and resolves its reader and analyzer as `corpus build`
/// does, loading the analyzer's resources.
pub(crate) fn resolve_build_inputs(
    request: &BuildRequest,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
) -> Result<BuildInputs, CliError> {
    let (validated, format) = validate_build_root(&request.root, request.input_format, config)?;
    let markdown = request
        .markdown
        .clone()
        .with_max_frontmatter_bytes(config.limits.max_stage_input_bytes);
    let reader_config = CorpusReadConfig::new(format, markdown);
    let reader = ReaderIdentity::derive(&reader_config, config.reader_normalization(format));

    let resolved_analyzer = InputAnalyzer::select(format, config, request.dict_path.as_deref())?
        .load(terminal.cancellation())?;
    let labels = request
        .token_labels
        .as_deref()
        .map(StandoffLabels::open)
        .transpose()?;
    if labels.is_some() && config.segmentation != SegmentationMode::Input {
        return Err(CliError::InvalidArgs(
            "--token-labels requires input segmentation".into(),
        ));
    }
    let base = resolved_analyzer.schema();
    let schema = if let Some(labels) = &labels {
        labels.schema(base)?
    } else {
        base.clone()
    };
    let base_descriptor = resolved_analyzer.descriptor();
    let annotated = labels
        .as_ref()
        .map(|labels| labels.descriptor(base_descriptor, &schema));
    let descriptor = annotated.as_ref().unwrap_or(base_descriptor);
    // The dictionary fingerprint is a recorded inspection fact, not an
    // identity input: the descriptor below already covers every resource that
    // reaches output, and keying on the fingerprint alone is what let two
    // Sudachi split modes address one artifact.
    let analysis = AnalysisInputs::with_token_schema(
        reader,
        lingrep_corpus::AdmissionIdentity::current(),
        descriptor,
        TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes()),
    )
    .map_err(CliError::corpus)?;
    let analyzer_record = lingrep_corpus::AnalyzerRecord::from_descriptor(descriptor);
    Ok(BuildInputs {
        validated,
        reader_config,
        resolved_analyzer,
        analysis,
        analyzer_record,
        schema,
        labels,
    })
}

/// Whether automatic artifact resolution reused an existing artifact or
/// published a new one.
pub(crate) enum EnsuredArtifact {
    Reused(PathBuf),
    Prepared(PathBuf),
}

impl EnsuredArtifact {
    pub(crate) fn into_path(self) -> PathBuf {
        match self {
            Self::Reused(path) | Self::Prepared(path) => path,
        }
    }
}

/// Where one `corpus build` run will publish, decided before any tokenizing
/// work begins.
enum Destination {
    /// The run builds and publishes there.
    Fresh {
        path: PathBuf,
        expected: Option<AnalysisIdentity>,
    },
    /// The canonical path already holds an artifact of this exact identity,
    /// so the run has nothing left to do but report it.
    Reuse(PathBuf),
}

/// Resolves the publication destination, reusing a matching canonical artifact.
///
/// An explicit `--output` is taken as spelled and always [`Destination::Fresh`];
/// the commit-time no-replace rename remains the sole guarantee that an existing
/// artifact is never overwritten, and this function neither relaxes nor relies
/// on anything but it. An omitted `--output` names the canonical
/// content-addressed destination, which is only knowable once the source has
/// been observed — and, when that destination already exists, is answered
/// without a build.
///
/// `Ok(None)` means observation was cancelled before a canonical name could be
/// derived, as it does for [`observe_root`].
#[allow(clippy::too_many_arguments)]
fn resolve_destination(
    output: Option<&Path>,
    root: &Path,
    config: &ExecutionCliConfig,
    reader_config: &CorpusReadConfig,
    terminal: &TerminalArbiter,
    analysis: &AnalysisInputs,
    analyzer: &lingrep_corpus::AnalyzerRecord,
    status: &PresentationProgress<io::Stderr>,
) -> Result<Option<Destination>, CliError> {
    if let Some(path) = output {
        return Ok(Some(Destination::Fresh {
            path: path.to_path_buf(),
            expected: None,
        }));
    }
    let Some(observed) = observe_root(
        root,
        config,
        reader_config,
        terminal.cancellation(),
        status,
        &mut |_| {},
    )?
    else {
        return Ok(None);
    };
    let expected = derive_analysis_identity(&observed, analysis);
    let destination = destination_for_analysis(root, &expected)?;

    // Path existence is not the question: an artifact whose recorded identity
    // matches can sit under a name this build would not derive, and checking
    // whether the canonical path exists would rebuild it as a duplicate sibling.
    // So the directory beside the source is scanned once, matching each candidate
    // by its own recorded identity.
    let directory = lingrep_corpus::containing_directory(&destination);
    let report = SiblingScan::scan(directory).map_err(|error| {
        CliError::Corpus(format!("cannot scan for prepared realizations: {error}"))
    })?;
    for (path, error) in &report.diagnostics {
        // A damaged sibling is reported and stepped over. It must not fail
        // this build, and it must not hide the realizations beside it.
        config
            .stderr
            .diagnostic(|writer| {
                writeln!(
                    writer,
                    "warning: ignoring unreadable artifact at {}: {error}",
                    path.display()
                )
            })
            .map_err(CliError::Io)?;
    }
    let request = RealizationRequest {
        source_identity: *observed.source_identity(),
        analysis,
        analyzer,
        trust: TrustClass::LocallyExecuted,
        destination: &destination,
    };
    match Realization::classify(&request, &report) {
        BuildOutcome::ExactReuse(path) => {
            if let Some(recorded) = report
                .realizations
                .iter()
                .find(|realization| realization.path == path)
                .and_then(|realization| realization.sentence_truncation)
                && recorded.count > 0
            {
                return Err(CliError::Corpus(format!(
                    "the artifact at {} contains {} truncated sentence(s); remove it or use --output to rebuild the complete corpus",
                    path.display(),
                    recorded.count
                )));
            }
            Ok(Some(Destination::Reuse(path)))
        }
        BuildOutcome::SiblingOf(siblings) => {
            for sibling in &siblings {
                let retained_size = artifact_bytes(&sibling.path).map_or_else(
                    |_| "retained size unavailable".to_owned(),
                    |bytes| format!("{bytes} apparent bytes retained"),
                );
                config
                    .stderr
                    .diagnostic(|writer| {
                        writeln!(
                            writer,
                            "note: {} realizes the same source under a different analysis ({}), {retained_size}",
                            sibling.path.display(),
                            describe_difference(sibling, analysis, analyzer)
                        )
                    })
                    .map_err(CliError::Io)?;
            }
            let source_arg = root
                .to_str()
                .filter(|source| !source.chars().any(char::is_control))
                .map_or_else(
                    || "--source SOURCE".to_owned(),
                    |source| format!("--source={}", lingrep_cli_common::quote_posix(source)),
                );
            config
                .stderr
                .diagnostic(|writer| {
                    writeln!(
                        writer,
                        "note: preview cleanup with `ling corpus prune {source_arg}` using the same analyzer and reader options. Add `--execute` to apply the reviewed plan."
                    )
                })
                .map_err(CliError::Io)?;
            Ok(Some(Destination::Fresh {
                path: destination,
                expected: Some(expected),
            }))
        }
        BuildOutcome::Fresh => Ok(Some(Destination::Fresh {
            path: destination,
            expected: Some(expected),
        })),
        BuildOutcome::ContradictoryDestination(path) => {
            // The canonical name is a digest over everything below, so
            // whatever disagrees, the analysis identity disagrees. Naming the
            // specific field as well is what turns "some identity is wrong"
            // into something an operator can act on.
            let detail = report
                .realizations
                .iter()
                .find(|realization| realization.path == path)
                .map_or_else(
                    || "unreadable".to_owned(),
                    |realization| {
                        if realization.source_identity == *observed.source_identity() {
                            describe_difference(realization, analysis, analyzer)
                        } else {
                            "source content".to_owned()
                        }
                    },
                );
            Err(CliError::Corpus(format!(
                "the artifact at {} records a different analysis identity ({detail}); \
                 remove it or pass an explicit --output",
                path.display()
            )))
        }
    }
}

/// The default artifact destination for this source and analysis.
pub(crate) fn canonical_destination(
    root: &Path,
    observed: &ObservedSources,
    analysis: &AnalysisInputs,
) -> Result<PathBuf, CliError> {
    destination_for_analysis(root, &derive_analysis_identity(observed, analysis))
}

fn destination_for_analysis(
    root: &Path,
    analysis_identity: &AnalysisIdentity,
) -> Result<PathBuf, CliError> {
    // Resolve roots such as `.` and `..` so the artifact is placed beside
    // the source tree. Keep a named root's spelling to match lingrep-web.
    let named = if root.file_name().is_some() {
        root.to_path_buf()
    } else {
        std::fs::canonicalize(root).map_err(CliError::Io)?
    };
    Ok(canonical_artifact_path(
        &named,
        analysis_identity,
        TrustClass::LocallyExecuted,
    ))
}

/// Names, deterministically, what distinguishes a sibling from this request.
///
/// Ordered so the report is reproducible over unchanged bytes, and phrased so
/// an identity-scheme difference is never reported as an analyzer difference:
/// the two artifacts may be the same analysis, addressed two ways.
fn describe_difference(
    sibling: &lingrep_corpus::SiblingRealization,
    analysis: &AnalysisInputs,
    analyzer: &lingrep_corpus::AnalyzerRecord,
) -> String {
    let mut differences = Vec::new();
    if sibling.reader != analysis.reader() {
        differences.push("reader");
    }
    if sibling.admission != analysis.admission() {
        differences.push("admission policy");
    }
    if sibling.analyzer.semantic_identity != analyzer.semantic_identity {
        differences.push("analyzer semantics");
    }
    if sibling.token_schema != analysis.token_schema() {
        differences.push("token schema");
    }
    if differences.is_empty() {
        // Everything semantic agrees, so the only thing left is how the
        // address was derived.
        return format!("identity derivation only: {:?}", sibling.scheme);
    }
    differences.join(", ")
}

/// Reports a published or reused artifact as `corpus inspect` reports it.
async fn report_artifact(
    artifact: PathBuf,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    inspect_artifact(
        &CorpusInspectArgs {
            field: None,
            verify: false,
            documents: false,
            metadata: false,
            annotations: false,
            after_span_kind: None,
            artifact,
            plan: false,
        },
        &TerminalArbiter::new(),
        output,
    )
    .await
}

/// Analyzes every sentence in one read window without changing its text.
fn analyze_window(
    window: &[BuildEntry],
    active: Option<&SourceDocument>,
    session: &mut impl AnalyzerSession,
    projection: &BoundProjection,
    config: &ExecutionCliConfig,
    limit: usize,
) -> Result<Vec<AnalyzedInput>, CliError> {
    let kind = match config.segmentation {
        SegmentationMode::Input => TextUnitKind::Sentence,
        SegmentationMode::Analyzer => TextUnitKind::Segment,
    };
    let mut inputs = Vec::new();
    let mut sources = Vec::new();
    let mut source = active.map(|document| document.logical_name.as_str());
    for (drained, event) in window {
        if let Some(document) = drained.last() {
            source = Some(document.logical_name.as_str());
        }
        let Some(sentence) = event.as_ref().and_then(AdmittedCorpusEvent::sentence) else {
            continue;
        };
        let input = if sentence.annotations.is_empty() {
            TextUnit::admit(
                InputUnitId::new(sentence.id.get()),
                kind,
                &sentence.text,
                config.normalization,
            )
            .map_err(CliError::corpus)?
        } else {
            TextUnit::annotated(
                InputUnitId::new(sentence.id.get()),
                kind,
                lingrep_core::analysis::AnnotatedText::new(
                    sentence.text.clone(),
                    sentence.annotations.to_vec(),
                )
                .map_err(CliError::corpus)?,
                config.normalization,
            )
            .map_err(CliError::corpus)?
        };
        let _ = input.identity();
        let actual = input.len();
        if kind == TextUnitKind::Sentence && actual > limit {
            return Err(ExecutionError::SentenceTooLarge {
                ordinal: sentence.id.get(),
                actual,
                limit,
                source_name: source.map(str::to_owned),
            }
            .into());
        }
        inputs.push(input);
        sources.push(source);
    }
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    let analyzed = session
        .analyze_bounded_batch(inputs, projection)
        .map_err(CliError::from)?
        .into_inputs()
        .into_vec();
    let mut stage_sentences = 0usize;
    let mut stage_bytes = 0usize;
    for (analyzed, source) in analyzed.iter().zip(sources) {
        for sentence in analyzed.sentences() {
            let bytes = sentence.source_range().as_usize().len();
            if bytes > limit {
                return Err(ExecutionError::SentenceTooLarge {
                    ordinal: analyzed.input().id().get(),
                    actual: bytes,
                    limit,
                    source_name: source.map(str::to_owned),
                }
                .into());
            }
            let actual = sentence
                .words()
                .resident_bytes()
                .map_err(|_| ExecutionError::ResourceAccounting)?;
            if kind == TextUnitKind::Segment {
                stage_sentences += 1;
                stage_bytes = stage_bytes
                    .checked_add(actual)
                    .ok_or(ExecutionError::ResourceAccounting)?;
                if stage_sentences > config.limits.max_stage_sentences {
                    return Err(CliError::Corpus(format!(
                        "analyzer produced more than {} sentences in a build batch; raise --batch-sentences",
                        config.limits.max_stage_sentences
                    )));
                }
            }
            if actual.max(stage_bytes) > config.limits.max_tokenized_bytes {
                return Err(ExecutionError::TokenizedSentenceTooLarge {
                    ordinal: analyzed.input().id().get(),
                    actual: actual.max(stage_bytes),
                    limit: config.limits.max_tokenized_bytes,
                    source_name: source.map(str::to_owned),
                }
                .into());
            }
        }
    }
    Ok(analyzed)
}

/// List stored names without reopening their sources.
pub fn run_list(output: OutputMode) -> Result<CommandOutcome, CliError> {
    use crate::protocol::inventory::CorpusNamesEnvelope;

    let items = crate::corpus_store::listed_names()?;
    let mut writer = io::stdout().lock();
    if items.is_empty() && output == OutputMode::Human {
        writeln!(writer, "No saved corpus names.").map_err(CliError::stdout)?;
    }
    for item in items {
        if output == OutputMode::Jsonl {
            crate::protocol::write_jsonl(&mut writer, &CorpusNamesEnvelope::new(item))?;
        } else {
            write!(writer, "{}", SafeText::from_untrusted(&item.name)).map_err(CliError::stdout)?;
            if let (Some(artifact), Some(analysis)) = (&item.artifact, &item.analysis) {
                write!(
                    writer,
                    "  {}  {analysis}",
                    SafeText::from_untrusted(&artifact.display().to_string())
                )
                .map_err(CliError::stdout)?;
            }
            if let Some(problem) = &item.problem {
                write!(writer, "  {}", SafeText::from_untrusted(problem))
                    .map_err(CliError::stdout)?;
            }
            writeln!(writer).map_err(CliError::stdout)?;
        }
    }
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

/// Inspect a stored artifact without reopening any source root.
pub fn run_inspect(
    args: &CorpusInspectArgs,
    _config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    let runtime = tokio::runtime::Runtime::new().map_err(CliError::Io)?;
    if let Some(field) = &args.field {
        let path = inspect_path(&args.artifact)?;
        return runtime.block_on(super::corpus_metadata::inspect_field(
            &path, field, terminal, output,
        ));
    }
    runtime.block_on(inspect_artifact(args, terminal, output))
}

pub(super) fn inspect_path(path: &Path) -> Result<PathBuf, CliError> {
    let reference = path
        .to_str()
        .and_then(crate::corpus_store::Reference::parse);
    match reference {
        Some(reference) if !path.exists() => crate::corpus_store::recorded(&reference),
        _ => Ok(path.to_path_buf()),
    }
}

pub(super) async fn annotation_report(
    artifact: &CorpusArtifact,
    view: &lingrep_corpus::ProvenanceView,
    after: Option<&str>,
    terminal: &TerminalArbiter,
) -> Result<Option<crate::protocol::sources::AnnotationReport>, CliError> {
    use crate::protocol::sources::{AnnotationReport, RelationCoverage};
    let cancel = terminal.cancellation();
    let Some(spans) = artifact.token_reader()?.span_kind_counts(after, cancel)? else {
        return Ok(None);
    };
    let Some(document) = view.document_annotation_coverage(cancel).await? else {
        return Ok(None);
    };
    Ok(Some(AnnotationReport {
        span_kinds: spans.kinds,
        unlisted_spans: spans.unlisted_spans,
        relation_layers: document
            .relation_layers
            .into_iter()
            .map(|(layer, count)| {
                (
                    layer,
                    RelationCoverage {
                        observed_sentences: count.observed_sentences,
                        edges: count.edges,
                    },
                )
            })
            .collect(),
        entity_memberships: document.entity_memberships,
    }))
}

async fn inspect_artifact(
    args: &CorpusInspectArgs,
    terminal: &TerminalArbiter,
    output: OutputMode,
) -> Result<CommandOutcome, CliError> {
    let started = Instant::now();
    let path = inspect_path(&args.artifact)?;
    let artifact = CorpusArtifact::open(&path)?;
    if (args.metadata || args.annotations) && output == OutputMode::Tsv {
        let flag = if args.metadata {
            "--metadata"
        } else {
            "--annotations"
        };
        return Err(CliError::InvalidArgs(format!(
            "corpus inspect {flag} requires human or JSONL output"
        )));
    }
    let verification = if args.verify {
        let report = artifact.verify_integrity().await?;
        Some(ArtifactVerification {
            components: report
                .components
                .into_iter()
                .map(|component| ComponentVerification {
                    name: component.name,
                    length_matches: component.length_matches,
                    blake3_matches: component.blake3_matches,
                })
                .collect(),
            compared_location_rows: report.compared_location_rows,
        })
    } else {
        None
    };
    let view = artifact.provenance_view().await?;
    let metadata = if args.metadata {
        Some(super::corpus_metadata::inspect_metadata(&view, artifact.document_count()).await?)
    } else {
        None
    };
    let annotations = if args.annotations {
        let Some(report) =
            annotation_report(&artifact, &view, args.after_span_kind.as_deref(), terminal).await?
        else {
            return Ok(CommandOutcome::Cancelled);
        };
        Some(report)
    } else {
        None
    };
    if terminal.cancellation().is_cancelled() {
        return Ok(CommandOutcome::Cancelled);
    }

    let record = artifact.analyzer();
    let analyzer = Box::new(crate::protocol::query::AnalyzerRun::new(
        record,
        artifact.trust_class().address_component(),
        &artifact.token_schema()?,
    ));
    let analysis = artifact.analysis_inputs()?;
    let report = artifact.discovery_report().clone();
    let run_id = random_id();
    with_run_id(run_id.clone(), || {
        let stdout = io::stdout();
        let mut writer = io::BufWriter::with_capacity(256 * 1024, stdout.lock());
        let mut scratch = Vec::new();
        if output == OutputMode::Human {
            writeln!(
                writer,
                "prepared corpus: {}",
                SafeText::from_untrusted(&path.display().to_string())
            )
            .map_err(CliError::stdout)?;
            writeln!(
                writer,
                "{} document(s), {} sentence(s), {} token(s)",
                artifact.document_count(),
                artifact.sentence_count(),
                artifact.token_count()
            )
            .map_err(CliError::stdout)?;
            writeln!(
                writer,
                "analyzer {} {}, segmentation {}, normalization {}, identity {}",
                record.family,
                record.profile,
                record.segmentation,
                record.normalization,
                record.semantic_identity
            )
            .map_err(CliError::stdout)?;
            if let Some(annotations) = &annotations {
                writeln!(writer, "Declared token attributes").map_err(CliError::stdout)?;
                for field in &analyzer.schema {
                    writeln!(
                        writer,
                        "  {}  {}",
                        SafeText::from_untrusted(&field.key),
                        field.kind
                    )
                    .map_err(CliError::stdout)?;
                }
                writeln!(writer, "Observed span kinds").map_err(CliError::stdout)?;
                for (kind, count) in &annotations.span_kinds {
                    writeln!(
                        writer,
                        "  {}  {count} spans",
                        SafeText::from_untrusted(kind)
                    )
                    .map_err(CliError::stdout)?;
                }
                if annotations.unlisted_spans > 0
                    && let Some((last, _)) = annotations.span_kinds.last_key_value()
                {
                    writeln!(
                        writer,
                        "  {} more spans. Continue with --after-span-kind={}",
                        annotations.unlisted_spans,
                        SafeText::from_untrusted(&lingrep_cli_common::quote_posix(last))
                    )
                    .map_err(CliError::stdout)?;
                }
                writeln!(writer, "Observed document relation layers").map_err(CliError::stdout)?;
                for (layer, count) in &annotations.relation_layers {
                    let label = serde_json::to_value(layer)
                        .map_err(|error| CliError::Parse(error.to_string()))?;
                    let label = label.as_str().unwrap_or_default();
                    writeln!(
                        writer,
                        "  {label}  {} sentences, {} edges",
                        count.observed_sentences, count.edges
                    )
                    .map_err(CliError::stdout)?;
                }
                writeln!(
                    writer,
                    "{} entity memberships",
                    annotations.entity_memberships
                )
                .map_err(CliError::stdout)?;
            }
        }
        publish_projected(
            &mut writer,
            &SourcesEnvelope::new(SourcesEvent::Run(SourcesRun {
                run_id: run_id.clone(),
                source_kind: SourcesKind::Artifact,
                reader_identity: encode_digest(analysis.reader().as_bytes()),
                admission_policy_identity: encode_digest(analysis.admission().as_bytes()),
                traversal_limits: TraversalLimits::from(&report.configured_limits),
                aggregate_state: AggregateState::Known {
                    inventory: protocol_inventory(report.inventory),
                },
                artifact_path: Some(path.display().to_string()),
                analyzer: Some(analyzer),
            })),
            output,
        )?;
        if args.documents {
            for document in artifact.documents() {
                if terminal.cancellation().is_cancelled() {
                    return Ok(CommandOutcome::Cancelled);
                }
                let document = document?;
                publish_projected_buffered(
                    &mut writer,
                    &mut scratch,
                    &SourcesEnvelope::new(SourcesEvent::Source(SourceData {
                        ordinal: document.ordinal,
                        logical_name: document.logical_name,
                        target_group_ordinal: document.target_group_ordinal,
                        external_target: document.external_target,
                        target_multiplicity: Some(document.target_multiplicity),
                    })),
                    output,
                )?;
            }
        }
        if !terminal.try_claim_completion() {
            return Ok(CommandOutcome::Cancelled);
        }
        if output == OutputMode::Human && verification.is_some() {
            writeln!(writer, "content verified").map_err(CliError::stdout)?;
        }
        publish_projected(
            &mut writer,
            &SourcesEnvelope::new(SourcesEvent::Complete(SourcesComplete {
                coverage: Coverage::Full,
                inventory: protocol_inventory(report.inventory),
                traversal_high_water: TraversalHighWater {
                    max_depth: report.observed.max_depth as u64,
                    examined_entries: report.observed.examined_entries,
                    max_directory_entries: report.observed.max_directory_entries as u64,
                    index_bytes: report.observed.index_bytes as u64,
                },
                ordered_inventory_digest: encode_digest(&report.ordered_inventory_digest),
                elapsed_millis: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
                termination: Termination::Eof,
                verification,
                metadata,
                annotations,
            })),
            output,
        )?;
        writer.flush().map_err(CliError::stdout)?;
        Ok(CommandOutcome::Success)
    })
}

/// Preflight source observation used to name a canonical artifact before the
/// build: consumes the bounded event stream once, tokenizing nothing. The
/// analysis identity — and therefore the destination — is only knowable after
/// the source has been observed, so this pass is the price of a
/// content-addressed default. `Ok(None)` means the run was cancelled.
///
/// The preflight registers nothing, but it must still drain the discovered-
/// document queue: `PreparedBuildEvents::next` pushes one entry per document
/// onto an unbounded queue, so leaving it unread grows it across the whole
/// traversal. The drain-then-break ordering matches `build_artifact`'s own
/// loop: a trailing document that yields no events is enqueued by the same
/// `next()` call that reports end of stream.
pub(crate) fn observe_root(
    root: &Path,
    config: &ExecutionCliConfig,
    reader_config: &CorpusReadConfig,
    cancellation: &CancellationFlag,
    progress: &PresentationProgress<io::Stderr>,
    on_document: &mut dyn FnMut(SourceDocument),
) -> Result<Option<ObservedSources>, CliError> {
    let mut read_sources = 0_u64;
    let validated = CorpusDiscovery::validate_root(root, config.traversal.clone())
        .map_err(|error| execution_discovery_error(&error))?;
    let observation = SourceObservation::new();
    let mut events = PreparedBuildEvents::new(
        validated,
        reader_config.clone(),
        config.limits.max_input_record_bytes,
        observation.clone(),
        &config.traversal,
    )
    .map_err(|error| execution_discovery_error(&error))?;

    loop {
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let event = events.next().transpose().map_err(build_input_error)?;
        let discovered = events.take_documents();
        let drained = discovered.len() as u64;
        discovered.into_iter().for_each(&mut *on_document);
        if drained > 0 {
            read_sources += drained;
            progress.snapshot(move || format!("identity pass: read {read_sources} sources"));
        }
        if event.is_none() {
            break;
        }
    }
    progress.end_stage();

    let discovery = events
        .into_discovery_report()
        .ok_or_else(|| CliError::Corpus("preflight discovery did not reach clean EOF".into()))?;
    let observed = observation.finish().map_err(CliError::corpus)?;
    if observed.document_count() != discovery.inventory.documents {
        return Err(CliError::Corpus(
            "observed document count disagrees with the discovery inventory".into(),
        ));
    }
    Ok(Some(observed))
}

fn build_input_error(error: io::Error) -> CliError {
    if let Some(discovery) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<DiscoveryError>())
    {
        return execution_discovery_error(discovery).into();
    }
    CliError::corpus(error)
}

fn run_sources_to<W: Write>(
    args: &CorpusSourcesArgs,
    config: &ExecutionCliConfig,
    terminal: &TerminalArbiter,
    output: OutputMode,
    writer: &mut W,
) -> Result<CommandOutcome, CliError> {
    let validated = CorpusDiscovery::validate_root(&args.root, config.traversal.clone())
        .map_err(|error| execution_discovery_error(&error))?;
    let format = if validated.is_directory() {
        // A directory defaults to Markdown; an explicit override selects a
        // supported CoNLL-U tree or the BCCWJ distribution root.
        args.input_format.unwrap_or(CorpusFormat::Markdown)
    } else {
        resolve_input_format(Some(&args.root), args.input_format)
    };
    crate::cli::validate_format_root(format, Some(&args.root), false)
        .map_err(CliError::InvalidArgs)?;
    let reader_config = CorpusReadConfig::new(
        format,
        args.markdown.resolve().map_err(CliError::InvalidArgs)?,
    );
    let run_id = random_id();
    let run = SourcesEnvelope::new(SourcesEvent::Run(SourcesRun {
        run_id: run_id.clone(),
        source_kind: SourcesKind::Live,
        reader_identity: encode_digest(
            ReaderIdentity::derive(&reader_config, config.reader_normalization(format)).as_bytes(),
        ),
        admission_policy_identity: encode_digest(
            lingrep_corpus::AdmissionIdentity::current().as_bytes(),
        ),
        traversal_limits: TraversalLimits::from(&config.traversal),
        aggregate_state: AggregateState::Pending,
        artifact_path: None,
        analyzer: None,
    }));
    let started = Instant::now();
    let progress = PresentationProgress::stderr(
        &config.stderr,
        config.progress,
        output,
        ResultDelivery::Streaming,
    );

    with_run_id(run_id, || {
        publish_projected(writer, &run, output)?;
        if terminal.cancellation().is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }

        if matches!(reader_config, CorpusReadConfig::Bccwj) {
            let discovery = BccwjSourcesDiscovery::new(&args.root, &config.traversal)
                .map_err(|error| execution_discovery_error(&error))?;
            return stream_discovery(discovery, terminal, writer, started, output, &progress);
        }
        let file_kind = reader_config
            .directory_file_kind()
            .unwrap_or(lingrep_core::corpus::CorpusFileKind::Markdown);
        let discovery = CorpusDiscovery::from_validated_root_for_kind(validated, file_kind)
            .map_err(|error| execution_discovery_error(&error))?;
        stream_discovery(
            GenericSourcesDiscovery(discovery),
            terminal,
            writer,
            started,
            output,
            &progress,
        )
    })
}

trait SourceDiscovery {
    fn next_document(&mut self) -> Result<Option<SourceDocument>, DiscoveryError>;
    fn finish(self) -> Result<DiscoveryReport, DiscoveryError>;
}

struct GenericSourcesDiscovery(CorpusDiscovery);

impl SourceDiscovery for GenericSourcesDiscovery {
    fn next_document(&mut self) -> Result<Option<SourceDocument>, DiscoveryError> {
        CorpusDiscovery::next_document(&mut self.0)
    }

    fn finish(self) -> Result<DiscoveryReport, DiscoveryError> {
        CorpusDiscovery::finish(self.0)
    }
}

/// The BCCWJ `corpus inventory` cursor: one `SourceData` per inventory
/// **zip**, byte-sorted. Context files are not sources — they are identity
/// inputs, reported nowhere here.
///
/// The unit is the zip because that is the unit this command's own
/// completion record counts, and the unit every other format uses:
/// `sources` lists what was discovered, not what was admitted from it, the
/// same way it lists a JSONL file rather than its records. Streaming one row
/// per zip *entry* while reporting `documents = <zip count>` made the
/// listing and the completion line disagree on a real distribution by four
/// orders of magnitude.
struct BccwjSourcesDiscovery(crate::bccwj_seam::BccwjCursor);

impl BccwjSourcesDiscovery {
    fn new(
        root: &std::path::Path,
        limits: &lingrep_core::corpus::TraversalLimits,
    ) -> Result<Self, DiscoveryError> {
        let inventory = lingrep_core::corpus::bccwj::BccwjInventory::discover(root, limits)
            .map_err(|source| DiscoveryError::IoAt {
                logical_path: root.to_path_buf(),
                source,
            })?;
        Ok(Self(crate::bccwj_seam::BccwjCursor::new(inventory.zips)))
    }
}

impl SourceDiscovery for BccwjSourcesDiscovery {
    fn next_document(&mut self) -> Result<Option<SourceDocument>, DiscoveryError> {
        Ok(self.0.next_document())
    }

    fn finish(self) -> Result<DiscoveryReport, DiscoveryError> {
        Ok(self.0.report())
    }
}

fn stream_discovery<W: Write, D: SourceDiscovery>(
    mut discovery: D,
    terminal: &TerminalArbiter,
    writer: &mut W,
    started: Instant,
    output: OutputMode,
    progress: &PresentationProgress<io::Stderr>,
) -> Result<CommandOutcome, CliError> {
    let mut listed = 0_u64;
    let mut scratch = Vec::new();
    loop {
        if terminal.cancellation().is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }
        let next = discovery.next_document();
        if terminal.cancellation().is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }
        let next = next.map_err(|error| execution_discovery_error(&error))?;
        let Some(document) = next else {
            break;
        };
        if terminal.cancellation().is_cancelled() {
            return Ok(CommandOutcome::Cancelled);
        }
        publish_projected_buffered(
            writer,
            &mut scratch,
            &SourcesEnvelope::new(SourcesEvent::Source(protocol_source(document))),
            output,
        )?;
        listed += 1;
        progress.snapshot(move || format!("listed {listed} sources"));
    }
    progress.finish();
    let report = discovery
        .finish()
        .map_err(|error| execution_discovery_error(&error))?;
    if !terminal.try_claim_completion() {
        return Ok(CommandOutcome::Cancelled);
    }
    publish_projected(
        writer,
        &SourcesEnvelope::new(SourcesEvent::Complete(protocol_complete(
            report,
            started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        ))),
        output,
    )?;
    writer.flush().map_err(CliError::stdout)?;
    Ok(CommandOutcome::Success)
}

fn protocol_source(document: SourceDocument) -> SourceData {
    SourceData {
        ordinal: document.ordinal,
        logical_name: document.logical_name,
        target_group_ordinal: document.target_group_ordinal,
        external_target: document.external_target,
        target_multiplicity: None,
    }
}

fn protocol_complete(report: DiscoveryReport, elapsed_millis: u64) -> SourcesComplete {
    SourcesComplete {
        coverage: Coverage::Full,
        inventory: protocol_inventory(report.inventory),
        traversal_high_water: TraversalHighWater {
            max_depth: report.observed.max_depth as u64,
            examined_entries: report.observed.examined_entries,
            max_directory_entries: report.observed.max_directory_entries as u64,
            index_bytes: report.observed.index_bytes as u64,
        },
        ordered_inventory_digest: encode_digest(&report.ordered_inventory_digest),
        elapsed_millis,
        termination: Termination::Eof,
        verification: None,
        metadata: None,
        annotations: None,
    }
}

fn publish<W: Write>(writer: &mut W, event: &SourcesEnvelope) -> Result<(), CliError> {
    write_jsonl(writer, event)
        .map_err(execution_output_error)
        .map_err(CliError::from)
}

fn publish_projected_buffered<W: Write>(
    writer: &mut W,
    scratch: &mut Vec<u8>,
    event: &SourcesEnvelope,
    output: OutputMode,
) -> Result<(), CliError> {
    match output {
        OutputMode::Jsonl => write_jsonl_buffered(writer, scratch, event)
            .map_err(execution_output_error)
            .map_err(CliError::from),
        OutputMode::Tsv | OutputMode::Human => publish_projected(writer, event, output),
    }
}

fn publish_projected<W: Write>(
    writer: &mut W,
    event: &SourcesEnvelope,
    output: OutputMode,
) -> Result<(), CliError> {
    match output {
        OutputMode::Jsonl => publish(writer, event),
        OutputMode::Tsv => match &event.event {
            SourcesEvent::Source(source) => write_source_tsv(
                writer,
                &SourceTsvRow {
                    ordinal: source.ordinal,
                    logical_name: source.logical_name.clone(),
                    target_group_ordinal: source.target_group_ordinal,
                    external_target: source.external_target,
                    target_multiplicity: source.target_multiplicity,
                },
            )
            .map_err(execution_output_error)
            .map_err(CliError::from),
            SourcesEvent::Run(_) | SourcesEvent::Complete(_) => Ok(()),
        },
        OutputMode::Human => match &event.event {
            SourcesEvent::Run(run) => {
                if run.source_kind == SourcesKind::Live {
                    writeln!(writer, "corpus inventory (live)")
                } else {
                    Ok(())
                }
            }
            SourcesEvent::Source(source) => writeln!(
                writer,
                "{:>8}  {}{}",
                source.ordinal,
                SafeText::from_untrusted(&source.logical_name),
                if source.external_target {
                    "  [external]"
                } else {
                    ""
                }
            ),
            SourcesEvent::Complete(complete) => {
                if let Some(metadata) = &complete.metadata {
                    super::corpus_metadata::write_metadata(writer, metadata)?;
                }
                writeln!(
                    writer,
                    "complete: {} source(s), {} distinct target(s), {} ms",
                    complete.inventory.documents,
                    complete.inventory.distinct_targets,
                    complete.elapsed_millis
                )
            }
        }
        .map_err(CliError::stdout),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;
    use crate::cli::Cli;

    struct CancelsDuringDiscovery {
        terminal: TerminalArbiter,
        signal: i32,
        result: Option<Result<Option<SourceDocument>, DiscoveryError>>,
    }

    impl SourceDiscovery for CancelsDuringDiscovery {
        #[expect(
            clippy::panic_in_result_fn,
            reason = "fixture: cancellation must already be latched before the next pull"
        )]
        fn next_document(&mut self) -> Result<Option<SourceDocument>, DiscoveryError> {
            assert!(self.terminal.try_cancel(self.signal));
            self.result.take().unwrap()
        }

        fn finish(self) -> Result<DiscoveryReport, DiscoveryError> {
            #[expect(
                clippy::unreachable,
                reason = "cancellation must stop before discovery finish"
            )]
            {
                unreachable!("cancellation must stop before discovery finish")
            }
        }
    }

    #[test]
    fn preclaimed_cancellation_stops_after_the_run_boundary() {
        let directory = TempDir::new().unwrap();
        std::fs::write(directory.path().join("a.md"), "a").unwrap();
        let cli = Cli::try_parse_from([
            "ling",
            "corpus",
            "inventory",
            directory.path().to_str().unwrap(),
        ])
        .unwrap();
        let config = cli.execution_config().unwrap();
        let args = cli.corpus_sources().unwrap();
        let terminal = TerminalArbiter::new();
        assert!(terminal.try_cancel(signal_hook::consts::SIGINT));
        let mut output = Vec::new();

        let outcome =
            run_sources_to(args, &config, &terminal, OutputMode::Jsonl, &mut output).unwrap();

        assert_eq!(outcome, CommandOutcome::Cancelled);
        let events = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], "run");
    }

    #[test]
    fn cancellation_claimed_during_discovery_does_not_publish_the_candidate_source() {
        for (signal, expected_exit) in [
            (signal_hook::consts::SIGINT, 130),
            (signal_hook::consts::SIGTERM, 143),
        ] {
            let terminal = TerminalArbiter::new();
            let discovery = CancelsDuringDiscovery {
                terminal: terminal.clone(),
                signal,
                result: Some(Ok(Some(SourceDocument {
                    ordinal: 1,
                    logical_name: "candidate.md".into(),
                    path: PathBuf::from("candidate.md"),
                    target_group_ordinal: 1,
                    external_target: false,
                }))),
            };
            let mut output = Vec::new();
            publish(
                &mut output,
                &SourcesEnvelope::new(SourcesEvent::Source(SourceData {
                    ordinal: 0,
                    logical_name: "committed.md".into(),
                    target_group_ordinal: 0,
                    external_target: false,
                    target_multiplicity: None,
                })),
            )
            .unwrap();

            let outcome = stream_discovery(
                discovery,
                &terminal,
                &mut output,
                Instant::now(),
                OutputMode::Jsonl,
                &PresentationProgress::stderr(
                    &crate::terminal::RunStderr::new(io::stderr()),
                    crate::presentation::ProgressMode::Never,
                    OutputMode::Jsonl,
                    ResultDelivery::Streaming,
                ),
            )
            .unwrap();

            assert_eq!(outcome, CommandOutcome::Cancelled);
            assert_eq!(terminal.winning_signal(), Some(signal));
            assert_eq!(
                crate::error::exit_code(crate::error::termination_for_signal(signal).unwrap()),
                expected_exit
            );
            let events = output
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["data"]["logical_name"], "committed.md");
        }
    }

    #[test]
    fn cancellation_claimed_during_failing_discovery_wins_over_the_error() {
        let terminal = TerminalArbiter::new();
        let discovery = CancelsDuringDiscovery {
            terminal: terminal.clone(),
            signal: signal_hook::consts::SIGTERM,
            result: Some(Err(DiscoveryError::IoAt {
                logical_path: PathBuf::from("candidate.md"),
                source: io::Error::other("simultaneous discovery failure"),
            })),
        };
        let mut output = Vec::new();

        let outcome = stream_discovery(
            discovery,
            &terminal,
            &mut output,
            Instant::now(),
            OutputMode::Jsonl,
            &PresentationProgress::stderr(
                &crate::terminal::RunStderr::new(io::stderr()),
                crate::presentation::ProgressMode::Never,
                OutputMode::Jsonl,
                ResultDelivery::Streaming,
            ),
        )
        .unwrap();

        assert_eq!(outcome, CommandOutcome::Cancelled);
        assert_eq!(
            terminal.winning_signal(),
            Some(signal_hook::consts::SIGTERM)
        );
        assert_eq!(
            crate::error::exit_code(
                crate::error::termination_for_signal(signal_hook::consts::SIGTERM).unwrap()
            ),
            143
        );
        assert!(output.is_empty());
    }
}
