//! Unified direct/prepared corpus resolution and matching-query execution session.

use lingrep_core::corpus::document_relations::DocumentLinkRequirements;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lingrep_core::analysis::AnalyzerSession;
use lingrep_core::corpus::{
    AdmittedCorpus, CorpusFormat, CorpusReadConfig, MarkdownDiagnostics, ScopeCounts,
    SectionPolicy, SourceMetadataProjection,
};
use lingrep_core::execution::{
    AnalysisBinding, BlockMatcher, CancellationFlag, CorpusSample, ExecutionError,
    ExecutionProgress, ExecutionReport, ExecutionRun, MatchSink, NativeAnalysisSource, Publication,
    RunOutcome, SampledSentences, SentenceAdmission, TokenizedAdmission, execute_observed,
};
use lingrep_core::fsm::{BoundCatalog, CompileOutput, CompiledCatalog, SentenceFilter};
use lingrep_core::scope::ScopeClause;
use lingrep_core::token_match::{AttributeKey, BoundProjection, TokenSchema};
use lingrep_corpus::{
    AnalysisInputs, AnalyzerRecord, BlockingProvenance, CorpusArtifact, PreparedSentenceSource,
    ReaderIdentity, ScopeResolution, TokenSchemaIdentity,
};
use rayon::ThreadPool;

use super::query_completion::{CompletionObservation, FilesystemCompletion};
use super::query_scope::resolve_prepared_scope;
use super::query_source::{BoxQuerySource, QueryInputStats, QuerySentenceSource};
use super::query_support::{
    Finished, build_worker_pool, finish_run, protocol_execution_limits, protocol_inventory,
    random_id, write_binding_notice, write_token_schema_notice,
};
use crate::analyzer_selection::{CliAnalyzerPlan, InputAnalyzer, ResolvedInputAnalyzer};
use crate::cli::{AnalyzerCliConfig, ExecutionCliConfig, QueryInputArgs};
use crate::direct_source::{
    DirectSentenceSource, FilesystemCorpusEvents, StdinObservation, admitted_filesystem_events,
    encode_digest, scoped, source_from_events, source_from_events_skipping_oversized,
};
use crate::error::CliError;
use crate::protocol::query::{
    AnalyzerRun, CompleteCorpus, Coverage, InventoryStats, QueryMode, ResourceHighWater,
    RunCounters, SampleReport, ScopeReport, SentenceExclusionsReport, TemporaryStorageLimits,
    TraversalLimits,
};
use crate::section_diagnostics::refuse_unanswerable;
use crate::terminal::TerminalArbiter;

pub(crate) enum ResolvedAnalysis {
    Direct(Box<CliAnalyzerPlan>),
    Tokenized(TokenSchema),
}

impl ResolvedAnalysis {
    pub(crate) fn binding<'a>(
        &'a self,
        workers: usize,
        pool: &'a ThreadPool,
    ) -> AnalysisBinding<Box<dyn AnalyzerSession + 'a>> {
        match self {
            Self::Direct(plan) => AnalysisBinding::Session(plan.create_lanes(workers, pool)),
            Self::Tokenized(schema) => AnalysisBinding::Prepared(schema.clone()),
        }
    }
}

pub(crate) struct QueryRunFacts {
    pub(crate) analyzer: AnalyzerRun,
    pub(crate) dictionary_identity: String,
    pub(crate) reader_identity: String,
    pub(crate) token_schema_identity: String,
    pub(crate) traversal_limits: TraversalLimits,
    pub(crate) block_sample_report: Option<SampleReport>,
    pub(crate) sentence_exclusions: Option<SentenceExclusionsReport>,
}

#[derive(Default)]
pub(crate) struct QueryScope {
    pub(crate) prepared_scope: Option<ScopeResolution>,
    pub(crate) section_labels: BTreeSet<String>,
    pub(crate) markdown_diagnostics: Option<lingrep_core::corpus::MarkdownDiagnostics>,
    pub(crate) read_time_policy: Option<SectionPolicy>,
}

impl QueryScope {
    pub(crate) fn warn_before_run(
        &self,
        clause: Option<&ScopeClause>,
        self_labels: &[String],
        config: &ExecutionCliConfig,
        run_id: &str,
    ) -> Result<(), CliError> {
        use crate::section_diagnostics::{
            warn_read_time_excluded, warn_self_label_no_ops, warn_unused_labels,
        };
        warn_self_label_no_ops(self_labels, config, run_id)?;
        if let Some(scope) = &self.prepared_scope {
            super::query_scope::warn_unavailable_metadata(scope, config, Some(run_id))?;
        }
        if let Some(clause) = clause {
            if let Some(policy) = &self.read_time_policy {
                warn_read_time_excluded(clause, policy, config, run_id)?;
            }
            if self.markdown_diagnostics.is_none() {
                warn_unused_labels(clause, &self.section_labels, config, run_id)?;
            }
        }
        Ok(())
    }

    pub(crate) fn report_after_run(
        &self,
        clause: Option<&ScopeClause>,
        counts: ScopeCounts,
        limited: bool,
        config: &ExecutionCliConfig,
        run_id: &str,
    ) -> Result<Option<crate::protocol::query::ScopeReport>, CliError> {
        if let (Some(clause), Some(diagnostics)) = (clause, &self.markdown_diagnostics) {
            crate::section_diagnostics::warn_unused_labels(
                clause,
                &diagnostics.observed_labels(),
                config,
                run_id,
            )?;
        }
        Ok(super::query_scope::build_scope_report(
            clause,
            self.prepared_scope.as_ref(),
            counts,
            limited,
        ))
    }
}

pub(crate) struct QueryProjection<'a> {
    pub(crate) selected: &'a [AttributeKey],
    pub(crate) additional: &'a [AttributeKey],
    pub(crate) all: bool,
}

impl QueryProjection<'_> {
    fn bind(
        &self,
        compiled: &CompileOutput,
        schema: &TokenSchema,
        analyzer: &str,
        config: &ExecutionCliConfig,
    ) -> Result<BoundCatalog, CliError> {
        let catalog_attributes = compiled.matcher.execution_attributes();
        let mut attributes = self
            .selected
            .iter()
            .filter(|key| catalog_attributes.contains(key) || schema.kind_for_key(key).is_some())
            .cloned()
            .collect::<Vec<_>>();
        if self.all {
            attributes.extend_from_slice(schema.keys());
        }
        for key in self.additional.iter().collect::<BTreeSet<_>>() {
            if schema.kind_for_key(key).is_some() {
                attributes.push(key.clone());
            } else if !catalog_attributes.contains(key) {
                super::query_support::write_warning(
                    &config.stderr,
                    config.diagnostic_format,
                    crate::protocol::diagnostic::DiagnosticStage::Catalog,
                    "attribute_unavailable",
                    format!(
                        "--publish-attribute {key}: this corpus's token schema ({analyzer}) \
                         does not carry `{key}`; it will be omitted from exported tokens"
                    ),
                    None,
                    Vec::new(),
                )
                .map_err(CliError::Io)?;
            }
        }
        let bound = compiled
            .matcher
            .bind_with_projection(schema, attributes)
            .map_err(|error| crate::attribute_binding::bind_refusal(&error, analyzer))?;
        crate::attribute_binding::write_unavailable_attribute_notices(
            &bound,
            &compiled.analysis,
            analyzer,
            config,
        )?;
        crate::attribute_binding::write_unfolded_text_notice(
            schema,
            &compiled.analysis,
            analyzer,
            config,
        )?;
        crate::attribute_binding::write_normalization_notices(compiled, config)?;
        Ok(bound)
    }
}

/// Validates a direct input root against `format` and builds its `CorpusReadConfig`.
///
/// Shared by direct query commands (`matches`, `summarize`, `tokenize`,
/// `attributes`) and `InteractiveExecution` so every direct surface enforces
/// the same format-root rules and Markdown frontmatter limit.
pub(crate) fn build_direct_reader_config(
    format: CorpusFormat,
    root: Option<&Path>,
    stdin: bool,
    markdown: &lingrep_cli_common::MarkdownReaderArgs,
    config: &ExecutionCliConfig,
) -> Result<(CorpusReadConfig, SectionPolicy), CliError> {
    crate::cli::validate_format_root(format, root, stdin).map_err(CliError::InvalidArgs)?;
    let markdown_config = markdown
        .resolve()
        .map_err(CliError::InvalidArgs)?
        .with_max_frontmatter_bytes(config.limits.max_stage_input_bytes);
    let policy = markdown_config.policy.clone();
    Ok((CorpusReadConfig::new(format, markdown_config), policy))
}

pub(crate) struct OpenedPreparedCorpus {
    artifact: CorpusArtifact,
    schema: TokenSchema,
    analyzer_name: String,
}

pub(crate) struct OpenedDirectCorpus<'a> {
    input: &'a QueryInputArgs,
    root: Option<&'a Path>,
    stdin: bool,
    format: CorpusFormat,
    dict_path: Option<PathBuf>,
    resolved: ResolvedInputAnalyzer,
    analyzer_name: String,
}

/// A corpus opened far enough to know its analyzer and token schema, before
/// binding a projection or opening its sentence stream.
pub(crate) enum OpenedCorpus<'a> {
    Prepared(Box<OpenedPreparedCorpus>),
    Direct(Box<OpenedDirectCorpus<'a>>),
}

/// The command family a sentence source is opened for, from which its
/// oversized-sentence handling follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceProfile {
    /// `tokenize` and `attributes`, which read tokens without matching.
    TokenStream,
    /// `matches`, `summarize` and `summarize --by-window`.
    Matching(QueryMode),
    /// `matches` without a result limit.
    FullMatches,
    /// `ling explore` scans.
    Interactive,
}

impl SourceProfile {
    /// How a prepared source admits a sentence whose tokens exceed the
    /// tokenized-byte limit.
    fn prepared_oversized_admission(self) -> TokenizedAdmission {
        match self {
            Self::TokenStream | Self::Interactive => TokenizedAdmission::Fail,
            Self::Matching(_) | Self::FullMatches => TokenizedAdmission::Omit,
        }
    }

    /// Whether a direct Markdown run skips oversized sentences, then fails
    /// after processing the remaining input.
    fn skips_oversized_direct_markdown(self) -> bool {
        matches!(self, Self::Matching(QueryMode::Matches) | Self::FullMatches)
    }
}

pub(crate) enum SourceSentences<'a> {
    All(Option<SourceMetadataProjection>),
    Candidates(&'a SentenceFilter),
}

/// Options governing how an [`OpenedCorpus`] opens its sentence stream.
pub(crate) struct CorpusSourceSpec<'a> {
    pub(crate) profile: SourceProfile,
    pub(crate) reading_constraint: bool,
    pub(crate) projection: BoundProjection,
    pub(crate) scope_clause: Option<&'a ScopeClause>,
    pub(crate) document: Option<u64>,
    pub(crate) exclude_sentences: Option<&'a Path>,
    pub(crate) sentences: SourceSentences<'a>,
    pub(crate) lookaround_divisions: Vec<compact_str::CompactString>,
    pub(crate) char_offsets: bool,
    pub(crate) block_sample: Option<CorpusSample>,
    pub(crate) needs_provenance: bool,
    pub(crate) document_relations: DocumentLinkRequirements,
    pub(crate) decode_pool: Option<Arc<ThreadPool>>,
    /// Applied only to prepared sources.
    pub(crate) cancellation: Option<CancellationFlag>,
}

impl CorpusSourceSpec<'_> {
    /// A spec reading every sentence with character offsets and no
    /// selection, metadata, lookaround or cancellation.
    pub(crate) fn new(profile: SourceProfile, projection: BoundProjection) -> Self {
        Self {
            profile,
            reading_constraint: false,
            projection,
            scope_clause: None,
            document: None,
            exclude_sentences: None,
            sentences: SourceSentences::All(None),
            lookaround_divisions: Vec::new(),
            char_offsets: true,
            block_sample: None,
            needs_provenance: false,
            document_relations: DocumentLinkRequirements::default(),
            decode_pool: None,
            cancellation: None,
        }
    }

    fn needs_prepared_provenance(&self) -> bool {
        self.needs_provenance
            || !self.document_relations.is_empty()
            || self.scope_clause.is_some()
            || self.document.is_some()
            || matches!(self.sentences, SourceSentences::All(Some(_)))
            || !self.lookaround_divisions.is_empty()
    }
}

/// A fully opened direct or prepared sentence source and its run metadata.
pub(crate) struct ResolvedCorpusSource {
    pub(crate) source: BoxQuerySource,
    pub(crate) lifecycle: CompletionObservation,
    pub(crate) analysis: ResolvedAnalysis,
    pub(crate) schema: TokenSchema,
    pub(crate) run: QueryRunFacts,
    pub(crate) scope: QueryScope,
    pub(crate) provenance: Option<Arc<BlockingProvenance>>,
    pub(crate) is_prepared: bool,
    pub(crate) pretokenized_conllu: bool,
}

/// A schema-bound token stream for non-matching corpus commands (`tokenize`,
/// `attributes`).
pub(crate) struct BoundTokenStream {
    pub(crate) source: Box<dyn QuerySentenceSource>,
    pub(crate) lifecycle: CompletionObservation,
    pub(crate) schema: TokenSchema,
    pub(crate) run: QueryRunFacts,
    pub(crate) scope: QueryScope,
    pub(crate) is_prepared: bool,
}

impl ResolvedCorpusSource {
    /// Wraps a direct native analyzer in [`NativeAnalysisSource`] so callers
    /// that read tokens directly (`tokenize`, `attributes`) always consume
    /// `ExecutionBatch::BoundTokenized`.
    pub(crate) fn into_bound_stream(
        self,
        projection: BoundProjection,
        reading_constraint: bool,
    ) -> Result<BoundTokenStream, CliError> {
        let source: Box<dyn QuerySentenceSource> = match self.analysis {
            ResolvedAnalysis::Direct(plan) if reading_constraint => {
                use lingrep_core::analysis::{AnalyzerPlan, NativeAnalyzerPlan};
                let CliAnalyzerPlan::Native(plan) = plan.as_ref() else {
                    return Err(CliError::InvalidArgs(
                        "--match-reading requires Vibrato".into(),
                    ));
                };
                let NativeAnalyzerPlan::Vibrato(plan) = plan.as_ref() else {
                    return Err(CliError::InvalidArgs(
                        "--match-reading requires Vibrato".into(),
                    ));
                };
                Box::new(super::tokenize_reading::ReadingSource::new(
                    self.source,
                    plan.create_session(),
                    projection,
                ))
            }
            ResolvedAnalysis::Direct(plan) => {
                let segmentation = plan.descriptor().segmentation();
                Box::new(NativeAnalysisSource::new(
                    self.source,
                    plan.create_session(),
                    projection,
                    segmentation,
                ))
            }
            ResolvedAnalysis::Tokenized(_) => self.source,
        };
        Ok(BoundTokenStream {
            source,
            lifecycle: self.lifecycle,
            schema: self.schema,
            run: self.run,
            scope: self.scope,
            is_prepared: self.is_prepared,
        })
    }
}

impl<'a> OpenedCorpus<'a> {
    pub(crate) fn open(
        input: &'a QueryInputArgs,
        selected_corpus: Option<&Path>,
        config: &ExecutionCliConfig,
        terminal: &TerminalArbiter,
    ) -> Result<Self, CliError> {
        if let Some(path) = selected_corpus {
            let artifact = CorpusArtifact::open(path)?;
            let schema = artifact.token_schema()?;
            let analyzer_name = crate::attribute_binding::analyzer_name(artifact.analyzer());
            Ok(Self::Prepared(Box::new(OpenedPreparedCorpus {
                artifact,
                schema,
                analyzer_name,
            })))
        } else {
            let root = input.root.as_deref();
            let stdin = root.is_none_or(|path| path == Path::new("-"));
            let format = input.direct_format();
            let analyzer = InputAnalyzer::select(format, config, input.dict_path.as_deref())?;
            let dict_path = analyzer.vibrato_path().map(Path::to_owned);
            let resolved = analyzer.load(terminal.cancellation())?;
            let analyzer_record = AnalyzerRecord::from_descriptor(resolved.descriptor());
            let analyzer_name = crate::attribute_binding::analyzer_name(&analyzer_record);
            Ok(Self::Direct(Box::new(OpenedDirectCorpus {
                input,
                root,
                stdin,
                format,
                dict_path,
                resolved,
                analyzer_name,
            })))
        }
    }

    pub(super) fn apply_reading_lexicon(
        &mut self,
        path: &Path,
        csv: &[u8],
    ) -> Result<(), CliError> {
        use lingrep_core::analysis::NativeAnalyzerPlan;

        let Self::Direct(direct) = self else {
            return Err(CliError::InvalidArgs(
                "--user-lexicon requires direct input".into(),
            ));
        };
        let ResolvedInputAnalyzer::Native(resolved) = &mut direct.resolved else {
            return Err(CliError::InvalidArgs(
                "--user-lexicon requires Vibrato".into(),
            ));
        };
        let CliAnalyzerPlan::Native(plan) = &mut resolved.plan else {
            return Err(CliError::InvalidArgs(
                "--user-lexicon requires Vibrato".into(),
            ));
        };
        let NativeAnalyzerPlan::Vibrato(plan) = plan.as_mut() else {
            return Err(CliError::InvalidArgs(
                "--user-lexicon requires Vibrato".into(),
            ));
        };
        *plan = plan.clone().with_user_lexicon(path, csv).map_err(|error| {
            CliError::Dictionary(format!(
                "Cannot load user lexicon {}: {error}",
                path.display()
            ))
        })?;
        Ok(())
    }

    pub(crate) fn schema(&self) -> &TokenSchema {
        match self {
            Self::Prepared(prepared) => &prepared.schema,
            Self::Direct(direct) => direct.resolved.schema(),
        }
    }

    pub(crate) fn analyzer_name(&self) -> &str {
        match self {
            Self::Prepared(prepared) => &prepared.analyzer_name,
            Self::Direct(direct) => &direct.analyzer_name,
        }
    }

    pub(crate) fn is_prepared(&self) -> bool {
        matches!(self, Self::Prepared(_))
    }

    pub(crate) fn full_projection(&self) -> Result<BoundProjection, CliError> {
        self.schema()
            .bind_projection(self.schema().keys().iter().cloned())
            .map_err(|error| CliError::Parse(error.to_string()))
    }

    pub(crate) fn write_direct_binding_notice(
        &self,
        matcher: &CompiledCatalog,
        config: &ExecutionCliConfig,
    ) -> Result<(), CliError> {
        if let Self::Direct(direct) = self
            && let Some(dictionary_path) = direct.dict_path.as_ref().and_then(|path| path.to_str())
        {
            write_binding_notice(matcher, dictionary_path, config)?;
        }
        Ok(())
    }

    pub(crate) fn into_source(
        self,
        spec: CorpusSourceSpec<'_>,
        config: &ExecutionCliConfig,
    ) -> Result<ResolvedCorpusSource, CliError> {
        match self {
            Self::Prepared(prepared) => prepared.into_source(spec, config),
            Self::Direct(direct) => direct.into_source(spec, config),
        }
    }
}

impl OpenedPreparedCorpus {
    fn into_source(
        self,
        spec: CorpusSourceSpec<'_>,
        config: &ExecutionCliConfig,
    ) -> Result<ResolvedCorpusSource, CliError> {
        let Self {
            artifact, schema, ..
        } = self;
        let provenance = spec
            .needs_prepared_provenance()
            .then(|| artifact.provenance_reader())
            .transpose()?;
        if let Some(reader) = provenance.as_deref()
            && !spec.lookaround_divisions.is_empty()
        {
            let observed: BTreeSet<String> = reader
                .block_on(reader.view().division_observation_counts())?
                .into_iter()
                .filter(|(_, documents)| *documents > 0)
                .map(|(kind, _)| kind)
                .collect();
            crate::attribute_binding::write_unobserved_division_notices(
                &spec.lookaround_divisions,
                |kind| observed.contains(kind),
                config,
                None,
            )?;
        }
        let (prepared_scope, section_labels) = if let Some(clause) = spec.scope_clause {
            let (resolution, labels) = resolve_prepared_scope(
                provenance
                    .as_deref()
                    .expect("scoped query opened provenance"),
                clause,
            )?;
            (Some(resolution), labels)
        } else {
            let resolution = spec
                .document
                .map(|document| {
                    super::query_scope::resolve_document(
                        provenance
                            .as_deref()
                            .expect("document selection opened provenance"),
                        document,
                        artifact.document_count(),
                    )
                })
                .transpose()?;
            (resolution, BTreeSet::new())
        };
        let admission = prepared_scope
            .as_ref()
            .map_or(SentenceAdmission::All, |resolved| {
                resolved.admission.clone()
            });
        let (excluded, sentence_exclusions) = spec
            .exclude_sentences
            .map(|path| super::query_scope::read_sentence_exclusions(path, &artifact))
            .transpose()?
            .unzip();
        let analysis = artifact.analysis_inputs()?;
        write_token_schema_notice(artifact.analyzer(), &analysis, &schema, config)?;
        let source =
            prepared_sentence_stream(&artifact, &spec, provenance.as_ref(), admission, excluded)?;
        let run = QueryRunFacts {
            analyzer: AnalyzerRun::new(
                artifact.analyzer(),
                artifact.trust_class().address_component(),
                &schema,
            ),
            dictionary_identity: encode_digest(artifact.dictionary_fingerprint()?.as_bytes()),
            reader_identity: encode_digest(analysis.reader().as_bytes()),
            token_schema_identity: encode_digest(analysis.token_schema().as_bytes()),
            traversal_limits: TraversalLimits::from(&artifact.discovery_report().configured_limits),
            block_sample_report: spec.block_sample.map(|sample| {
                SampleReport::token_block(
                    sample,
                    artifact
                        .recorded_identity()
                        .components
                        .get("tokens.v1.zst")
                        .expect("validated artifact has a token component")
                        .clone(),
                )
            }),
            sentence_exclusions,
        };
        let pretokenized_conllu = schema == lingrep_core::corpus::conllu::token_schema();
        Ok(ResolvedCorpusSource {
            scope: QueryScope {
                prepared_scope,
                section_labels,
                ..QueryScope::default()
            },
            provenance,
            source: Box::new(source),
            lifecycle: CompletionObservation::Prepared {
                source_identity: encode_digest(artifact.source_identity().as_bytes()),
                analysis_identity: encode_digest(artifact.analysis_identity().as_bytes()),
                inventory: protocol_inventory(*artifact.inventory_stats()),
            },
            analysis: ResolvedAnalysis::Tokenized(schema.clone()),
            schema,
            run,
            is_prepared: true,
            pretokenized_conllu,
        })
    }
}

/// Opens `artifact`'s sentence stream as `spec` selects, opening the
/// provenance reader the selection reads.
pub(crate) fn open_prepared_sentence_stream(
    artifact: &CorpusArtifact,
    spec: &CorpusSourceSpec<'_>,
) -> Result<PreparedSentenceSource, CliError> {
    let provenance = spec
        .needs_prepared_provenance()
        .then(|| artifact.provenance_reader())
        .transpose()?;
    prepared_sentence_stream(
        artifact,
        spec,
        provenance.as_ref(),
        SentenceAdmission::All,
        None,
    )
}

/// Opens `artifact`'s sentence stream as `spec` selects, admitting the
/// sentences `admission` admits and `excluded` does not name.
fn prepared_sentence_stream(
    artifact: &CorpusArtifact,
    spec: &CorpusSourceSpec<'_>,
    provenance: Option<&Arc<BlockingProvenance>>,
    admission: SentenceAdmission,
    excluded: Option<Arc<roaring::RoaringTreemap>>,
) -> Result<PreparedSentenceSource, CliError> {
    let source = match &spec.sentences {
        SourceSentences::All(Some(metadata)) => artifact.bound_sentence_source_with_metadata(
            &spec.projection,
            metadata.clone(),
            Arc::clone(provenance.expect("metadata projection opened provenance")),
        )?,
        SourceSentences::Candidates(filter) => {
            artifact.filtered_sentence_source(&spec.projection, filter)?
        }
        SourceSentences::All(None) => artifact.bound_sentence_source(&spec.projection)?,
    };
    let source = if spec.lookaround_divisions.is_empty() {
        source
    } else {
        artifact.with_lookaround_divisions(
            source,
            spec.lookaround_divisions.clone(),
            Arc::clone(provenance.expect("lookaround divisions opened provenance")),
        )?
    };
    let source = if spec.document_relations.is_empty() {
        source
    } else {
        artifact.with_relation_lookup(
            source,
            Arc::clone(provenance.expect("document relations opened provenance")),
            spec.document_relations,
        )?
    };
    let source = if spec.char_offsets {
        source
    } else {
        source.without_char_offsets()
    };
    let source = match &spec.decode_pool {
        Some(pool) => source.with_decode_pool(Arc::clone(pool)),
        None => source,
    };
    let source = source
        .with_block_sample(spec.block_sample)
        .with_admission(admission)
        .with_tokenized_admission(spec.profile.prepared_oversized_admission());
    let source = match excluded {
        Some(ordinals) => source.with_excluded_sentences(ordinals),
        None => source,
    };
    Ok(match &spec.cancellation {
        Some(cancellation) => source.with_cancellation(cancellation.clone()),
        None => source,
    })
}

impl OpenedDirectCorpus<'_> {
    fn into_source(
        self,
        spec: CorpusSourceSpec<'_>,
        config: &ExecutionCliConfig,
    ) -> Result<ResolvedCorpusSource, CliError> {
        if !spec.document_relations.is_empty() {
            return Err(CliError::InvalidArgs(
                "document relation queries require a prepared corpus".into(),
            ));
        }
        let Self {
            input,
            root,
            stdin,
            format,
            resolved,
            ..
        } = self;
        let schema = resolved.schema().clone();
        let descriptor = resolved.descriptor().clone();
        let dictionary_digest = resolved.resource_identity();
        let analyzer_plan = resolved.into_native_plan();
        let analyzer_run = AnalyzerRun::new(
            &AnalyzerRecord::from_descriptor(&descriptor),
            "locally-executed",
            &schema,
        );

        let (reader_config, policy) =
            build_direct_reader_config(format, root, stdin, &input.markdown, config)?;
        let reader_config = if spec.reading_constraint {
            CorpusReadConfig::JsonlReading
        } else {
            reader_config
        };
        if let Some(clause) = spec.scope_clause {
            refuse_unanswerable(
                clause,
                format.supports_section_labels(),
                &format!("{format:?} input").to_lowercase(),
            )?;
        }
        let reader_identity =
            ReaderIdentity::derive(&reader_config, config.reader_normalization(format));
        let analysis_inputs = AnalysisInputs::with_token_schema(
            reader_identity,
            lingrep_corpus::AdmissionIdentity::current(),
            &descriptor,
            TokenSchemaIdentity::from_bytes(*schema.digest().as_bytes()),
        )
        .map_err(CliError::corpus)?;
        let run = QueryRunFacts {
            block_sample_report: None,
            analyzer: analyzer_run,
            dictionary_identity: encode_digest(&dictionary_digest),
            reader_identity: encode_digest(reader_identity.as_bytes()),
            token_schema_identity: encode_digest(analysis_inputs.token_schema().as_bytes()),
            traversal_limits: TraversalLimits::from(&config.traversal),
            sentence_exclusions: None,
        };
        let (source, observation) = open_direct_sentence_stream(
            root.filter(|_| !stdin),
            reader_config,
            format,
            spec,
            config,
        )?;
        let (lifecycle, markdown_diagnostics) = match observation {
            DirectReadObservation::Stdin(observation) => (
                CompletionObservation::Stdin {
                    stream_id: random_id(),
                    observation,
                },
                None,
            ),
            DirectReadObservation::Filesystem(diagnostics) => (
                CompletionObservation::Filesystem {
                    analysis: analysis_inputs,
                },
                Some(diagnostics),
            ),
        };
        Ok(ResolvedCorpusSource {
            scope: QueryScope {
                markdown_diagnostics,
                read_time_policy: Some(policy),
                ..QueryScope::default()
            },
            provenance: None,
            source,
            lifecycle,
            analysis: analyzer_plan.map_or_else(
                || ResolvedAnalysis::Tokenized(schema.clone()),
                |plan| ResolvedAnalysis::Direct(Box::new(plan)),
            ),
            schema,
            run,
            is_prepared: false,
            pretokenized_conllu: format == CorpusFormat::Conllu,
        })
    }
}

/// What reading a direct input observed beside its sentences.
pub(crate) enum DirectReadObservation {
    Stdin(StdinObservation),
    Filesystem(MarkdownDiagnostics),
}

/// Opens the direct sentence stream under `root`, or over stdin when `root`
/// is `None`, as `spec` selects.
pub(crate) fn open_direct_sentence_stream(
    root: Option<&Path>,
    reader_config: CorpusReadConfig,
    format: CorpusFormat,
    spec: CorpusSourceSpec<'_>,
    config: &ExecutionCliConfig,
) -> Result<(BoxQuerySource, DirectReadObservation), CliError> {
    let Some(root) = root else {
        let (observation, events) = crate::direct_source::stdin_events(
            &reader_config,
            config.limits.max_input_record_bytes,
        );
        let source = source_from_events(scoped(AdmittedCorpus::new(events), spec.scope_clause));
        return Ok((
            Box::new(with_direct_options(source, format, spec, config)),
            DirectReadObservation::Stdin(observation),
        ));
    };
    let (events, diagnostics) = FilesystemCorpusEvents::new(
        root,
        reader_config,
        config.traversal.clone(),
        config.limits.max_input_record_bytes,
    )?;
    let admitted = scoped(admitted_filesystem_events(events), spec.scope_clause);
    let source =
        if spec.profile.skips_oversized_direct_markdown() && format == CorpusFormat::Markdown {
            source_from_events_skipping_oversized(admitted)
        } else {
            source_from_events(admitted)
        };
    Ok((
        Box::new(with_direct_options(source, format, spec, config)),
        DirectReadObservation::Filesystem(diagnostics),
    ))
}

fn with_direct_options<I>(
    source: DirectSentenceSource<AdmittedCorpus<I>>,
    format: CorpusFormat,
    spec: CorpusSourceSpec<'_>,
    config: &ExecutionCliConfig,
) -> DirectSentenceSource<AdmittedCorpus<I>> {
    let metadata = match spec.sentences {
        SourceSentences::All(metadata) => metadata,
        SourceSentences::Candidates(_) => None,
    };
    let batch_across_documents = spec.profile == SourceProfile::FullMatches
        && format == CorpusFormat::Jsonl
        && config.workers > 1
        && matches!(
            config.analyzer,
            AnalyzerCliConfig::Vibrato | AnalyzerCliConfig::Sudachi { .. }
        )
        && metadata.is_none();
    source
        .with_ordered_documents()
        .with_cross_document_batches(batch_across_documents)
        .with_normalization(config.normalization)
        .with_segmentation(config.segmentation)
        .with_projection(spec.projection)
        .with_source_metadata(metadata)
        .with_lookaround_divisions(spec.lookaround_divisions)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SentenceVisits {
    All,
    Candidates,
}

#[derive(Clone, Copy)]
pub(crate) enum QuerySampling {
    None,
    Sentences(CorpusSample),
    Blocks(CorpusSample),
}

impl QuerySampling {
    pub(crate) fn new(sample: Option<CorpusSample>, blocks: bool) -> Self {
        match sample {
            Some(sample) if blocks => Self::Blocks(sample),
            Some(sample) => Self::Sentences(sample),
            None => Self::None,
        }
    }
}

/// Typed specification for opening a matching-query session (`matches`,
/// `summarize`, `window_counts`).
pub(crate) struct MatchingQuerySpec<'a> {
    pub(crate) input: &'a QueryInputArgs,
    pub(crate) selected_corpus: Option<&'a Path>,
    pub(crate) compiled: &'a CompileOutput,
    pub(crate) projection: QueryProjection<'a>,
    pub(crate) scope_clause: Option<&'a ScopeClause>,
    pub(crate) document: Option<u64>,
    pub(crate) exclude_sentences: Option<&'a Path>,
    pub(crate) profile: SourceProfile,
    pub(crate) char_offsets: bool,
    pub(crate) metadata_projection: Option<SourceMetadataProjection>,
    pub(crate) sampling: QuerySampling,
    pub(crate) sentence_visits: SentenceVisits,
    pub(crate) needs_provenance: bool,
}

/// Shared execution session for matching queries (`matches`, `summarize`,
/// `window_counts`), owning the caller-owned Rayon pool, bound catalog,
/// resolved corpus source, and run identity.
pub(crate) struct MatchingQuerySession {
    pub(crate) pool: Arc<ThreadPool>,
    pub(crate) run_id: String,
    source: BoxQuerySource,
    pub(crate) lifecycle: CompletionObservation,
    pub(crate) analysis: ResolvedAnalysis,
    pub(crate) bound: BoundCatalog,
    pub(crate) run: QueryRunFacts,
    pub(crate) scope: QueryScope,
    pub(crate) provenance: Option<Arc<BlockingProvenance>>,
    sentence_sample: Option<CorpusSample>,
}

pub(crate) enum MatchingRunOutcome {
    Cancelled,
    Completed(Box<CompletedMatchingQuery>),
}

pub(crate) struct CompletedMatchingQuery {
    lifecycle: CompletionObservation,
    pub(crate) metrics: QueryCompletionMetrics,
}

pub(crate) struct QueryCompletionMetrics {
    pub(crate) report: ExecutionReport,
    max_tokenized_bytes: usize,
    source_stats: QueryInputStats,
    scope: QueryScope,
    run_id: String,
}

impl MatchingQuerySession {
    pub(crate) fn open(
        spec: MatchingQuerySpec<'_>,
        config: &ExecutionCliConfig,
        terminal: &TerminalArbiter,
    ) -> Result<Self, CliError> {
        Self::open_with_token_reader(spec, config, terminal, false).map(|(session, _)| session)
    }

    pub(crate) fn open_with_token_reader(
        spec: MatchingQuerySpec<'_>,
        config: &ExecutionCliConfig,
        terminal: &TerminalArbiter,
        read_token_counts: bool,
    ) -> Result<(Self, Option<lingrep_corpus::PreparedTokenReader>), CliError> {
        if spec.exclude_sentences.is_some() && spec.selected_corpus.is_none() {
            return Err(CliError::InvalidArgs(
                "--exclude-sentences requires --corpus or --cache".into(),
            ));
        }
        if matches!(spec.sampling, QuerySampling::Blocks(_)) && spec.selected_corpus.is_none() {
            return Err(CliError::InvalidArgs(
                "--sample-blocks requires --corpus".into(),
            ));
        }
        // Built before opening a prepared source so multi-block decode shares
        // the caller-owned pool instead of spawning its own.
        let pool = build_worker_pool(config.workers)?;
        let opened = OpenedCorpus::open(spec.input, spec.selected_corpus, config, terminal)?;
        opened.write_direct_binding_notice(&spec.compiled.matcher, config)?;
        let bound = spec.projection.bind(
            spec.compiled,
            opened.schema(),
            opened.analyzer_name(),
            config,
        )?;
        let division_kinds = spec.compiled.matcher.lookaround_division_kinds();
        let token_reader = match &opened {
            OpenedCorpus::Prepared(prepared) if read_token_counts => {
                Some(prepared.artifact.token_reader()?)
            }
            _ => None,
        };
        let sentences = match bound.sentence_filter() {
            Some(filter)
                if spec.sentence_visits == SentenceVisits::Candidates
                    && matches!(spec.sampling, QuerySampling::None)
                    && spec.scope_clause.is_none()
                    && spec.document.is_none()
                    && spec.metadata_projection.is_none() =>
            {
                SourceSentences::Candidates(filter)
            }
            _ => SourceSentences::All(spec.metadata_projection),
        };
        let (sentence_sample, block_sample) = match spec.sampling {
            QuerySampling::None => (None, None),
            QuerySampling::Sentences(sample) => (Some(sample), None),
            QuerySampling::Blocks(sample) => (None, Some(sample)),
        };
        let resolved = opened.into_source(
            CorpusSourceSpec {
                reading_constraint: false,
                profile: spec.profile,
                projection: bound.projection().clone(),
                scope_clause: spec.scope_clause,
                document: spec.document,
                exclude_sentences: spec.exclude_sentences,
                sentences,
                lookaround_divisions: division_kinds,
                char_offsets: spec.char_offsets,
                block_sample,
                needs_provenance: spec.needs_provenance,
                document_relations: spec.compiled.matcher.document_link_requirements(),
                decode_pool: Some(Arc::clone(&pool)),
                cancellation: Some(terminal.cancellation().clone()),
            },
            config,
        )?;
        Ok((
            Self {
                pool,
                run_id: random_id(),
                source: resolved.source,
                lifecycle: resolved.lifecycle,
                analysis: resolved.analysis,
                bound,
                run: resolved.run,
                scope: resolved.scope,
                provenance: resolved.provenance,
                sentence_sample,
            },
            token_reader,
        ))
    }

    pub(super) fn prepared_blocks<'a>(
        &'a mut self,
        publication: Publication,
        cancel: &'a CancellationFlag,
    ) -> Option<(
        &'a mut PreparedSentenceSource,
        BlockMatcher<'a>,
        &'a ThreadPool,
    )> {
        if self.sentence_sample.is_some() {
            return None;
        }
        let source = self.source.as_prepared_mut()?;
        if !source.supports_block_local_waves() {
            return None;
        }
        let matcher = BlockMatcher::new(&self.bound, publication, cancel)?;
        Some((source, matcher, &self.pool))
    }

    pub(crate) fn into_completed(
        self,
        report: ExecutionReport,
        max_tokenized_bytes: usize,
    ) -> MatchingRunOutcome {
        MatchingRunOutcome::Completed(Box::new(CompletedMatchingQuery {
            lifecycle: self.lifecycle,
            metrics: QueryCompletionMetrics {
                report,
                max_tokenized_bytes,
                source_stats: self.source.into_stats(),
                scope: self.scope,
                run_id: self.run_id,
            },
        }))
    }

    /// Runs `execute_observed` over the session's bound catalog and corpus,
    /// tracking tokenized-batch high-water bytes and honoring scope admission.
    pub(crate) fn execute<S>(
        mut self,
        publication: impl Into<Publication>,
        config: &ExecutionCliConfig,
        terminal: &TerminalArbiter,
        sink: &mut S,
        progress: &mut impl FnMut(ExecutionProgress, &S),
    ) -> Result<MatchingRunOutcome, ExecutionError>
    where
        S: MatchSink,
    {
        let mut max_tokenized_bytes = 0usize;
        let mut observer = |observation: lingrep_core::execution::TokenizedBatchObservation| {
            max_tokenized_bytes = max_tokenized_bytes.max(observation.charged_bytes);
            Ok(())
        };
        // Analysis lanes, not one session: tokenization is the single-threaded
        // stage an uncached run is paced by, and the pool matching already
        // uses is idle while it runs. A prepared source analyzes nothing and
        // builds none of this.
        let binding = self.analysis.binding(config.workers, &self.pool);
        let admission = self
            .scope
            .prepared_scope
            .as_ref()
            .map_or(&SentenceAdmission::All, |resolved| &resolved.admission);
        let outcome = execute_observed(
            ExecutionRun {
                binding,
                catalog: &self.bound,
                limits: config.limits,
                logical_batch_sentences: config.limits.max_stage_sentences,
                admission,
                publication: publication.into(),
            },
            SampledSentences::new(&mut self.source, self.sentence_sample),
            &self.pool,
            terminal.cancellation(),
            sink,
            progress,
            &mut observer,
        )?;
        match outcome {
            RunOutcome::Cancelled(_) => Ok(MatchingRunOutcome::Cancelled),
            RunOutcome::Completed(report) => Ok(self.into_completed(report, max_tokenized_bytes)),
        }
    }
}

pub(super) struct ValidatedQuery {
    pub(super) corpus: CompleteCorpus,
    pub(super) inventory: Option<InventoryStats>,
    pub(super) metrics: QueryCompletionMetrics,
}

impl CompletedMatchingQuery {
    pub(super) fn finish<T>(
        self,
        coverage: Coverage,
        claim: impl FnOnce() -> bool,
        finalize: impl FnOnce(&CompleteCorpus) -> Result<Option<T>, CliError>,
    ) -> Result<Finished<(ValidatedQuery, T)>, CliError> {
        let filesystem = match coverage {
            Coverage::Full => FilesystemCompletion::Full,
            Coverage::Prefix => FilesystemCompletion::PrefixUnavailable,
        };
        finish_run(
            claim,
            || {
                let (corpus, inventory) = self.lifecycle.complete(
                    filesystem,
                    self.metrics.source_stats.filesystem_observation(),
                )?;
                Ok(ValidatedQuery {
                    corpus,
                    inventory,
                    metrics: self.metrics,
                })
            },
            |query| finalize(&query.corpus),
            |query| query.metrics.source_stats.oversized_sentence_omissions(),
        )
    }
}

impl QueryCompletionMetrics {
    pub(super) fn scope_report(
        &self,
        clause: Option<&ScopeClause>,
        limited: bool,
        config: &ExecutionCliConfig,
    ) -> Result<Option<ScopeReport>, CliError> {
        self.scope.report_after_run(
            clause,
            self.source_stats.scope_counts(),
            limited,
            config,
            &self.run_id,
        )
    }

    pub(crate) fn write_post_run_notices(
        &self,
        compiled: &CompileOutput,
        config: &ExecutionCliConfig,
        limited: bool,
        observed_span_kind: Option<(&str, bool)>,
        trace_policy: bool,
    ) -> Result<(), CliError> {
        crate::attribute_binding::write_out_of_set_label_notices(
            compiled.matcher.label_declarations(),
            &self.report.out_of_set_labels,
            config,
            &self.run_id,
        )?;
        if !limited {
            crate::attribute_binding::write_unobserved_span_kind_notices(
                &compiled.matcher,
                &self.report,
                observed_span_kind,
                config,
                &self.run_id,
            )?;
        }
        if !limited && let Some(observed) = self.source_stats.observed_division_kinds() {
            crate::attribute_binding::write_unobserved_division_notices(
                &compiled.matcher.lookaround_division_kinds(),
                |kind| observed.contains(kind),
                config,
                Some(&self.run_id),
            )?;
        }
        if trace_policy {
            crate::policy_report::write_requested(
                &config.stderr,
                compiled.matcher.catalog_policy(),
                self.report.policy_stats.captures_dropped,
                self.report.program_stats.per_operation(),
                self.report.trace.as_ref(),
            )?;
        }
        Ok(())
    }

    pub(crate) fn run_counters(
        &self,
        records_emitted: u64,
        records_unkeyed: u64,
        offsets_omitted: u64,
    ) -> Result<RunCounters, CliError> {
        let sentences_proven_absent = self.source_stats.sentences_proven_absent();
        let sentences_admitted = self
            .report
            .counts
            .sentences_admitted
            .checked_add(sentences_proven_absent)
            .ok_or_else(|| CliError::Corpus("sentence admission counter overflow".into()))?;
        Ok(RunCounters {
            documents_admitted: self.source_stats.documents_admitted(),
            sentences_admitted,
            sentences_proven_absent,
            sentences_matched: self.report.counts.sentences_matched,
            tokens_scanned: self.report.counts.tokens_scanned,
            matches_found: self.report.counts.matches_found,
            records_emitted,
            records_unkeyed,
            captures_dropped: self.report.policy_stats.captures_dropped,
            offsets_omitted,
        })
    }

    pub(crate) fn resource_high_water(
        &self,
        temporary_storage_bytes: u64,
        config: &ExecutionCliConfig,
    ) -> ResourceHighWater {
        ResourceHighWater {
            staged_raw_bytes: self
                .source_stats
                .max_staged_raw_bytes()
                .try_into()
                .unwrap_or(u64::MAX),
            tokenized_bytes: self.max_tokenized_bytes.try_into().unwrap_or(u64::MAX),
            temporary_storage_bytes,
            execution_limits: protocol_execution_limits(config),
            temporary_storage_limits: TemporaryStorageLimits {
                max_temp_bytes: config.max_temp_bytes,
            },
        }
    }
}
