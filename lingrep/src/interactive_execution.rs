//! Bounded direct/prepared execution shared by retained human workflows.

use lingrep_core::corpus::document_relations::DocumentLinkRequirements;

use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::OnceLock;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use lingrep_core::analysis::{
    AnalyzerLanes, AnalyzerPlan as _, AnalyzerSession, AnnotatedAnalysisSession, VibratoPlan,
};
use lingrep_core::corpus::{CorpusFormat, CorpusReadConfig, conllu, resolve_input_format};
use lingrep_core::dictionary::create_tokenizer_from_path;
#[cfg(test)]
use lingrep_core::dictionary::{create_tokenizer, load_dictionary_data};
#[cfg(test)]
use lingrep_core::execution::ExecutionLimits;
use lingrep_core::execution::{
    AnalysisBinding, BoundSentenceInput, CancellationFlag, EnhancedGraphInput, ExecutionProgress,
    ExecutionRun, MatchSink, PolicySelection, RunOutcome, SentenceAdmission, execute_analyzed,
};
use lingrep_core::fsm::{BoundCatalog, CompiledCatalog};
use lingrep_core::spill::TempBudget;
use lingrep_core::token_match::{
    BoundProjection, BoundTokenSentence, TokenInfo, TokenSchema, display_surface_attributes,
};
use lingrep_corpus::CorpusArtifact;

use crate::cli::{ExecutionCliConfig, QueryInputArgs};
use crate::commands::query_resolution::{
    CorpusSourceSpec, SourceProfile, build_direct_reader_config, open_direct_sentence_stream,
    open_prepared_sentence_stream,
};
use crate::commands::query_source::BoxQuerySource;
use crate::commands::query_support::build_worker_pool;
use crate::error::CliError;

/// The format of a direct root, with stdin (`-`) treated as no path.
fn direct_format(args: &QueryInputArgs) -> CorpusFormat {
    let root = args.root.as_deref().filter(|path| *path != Path::new("-"));
    resolve_input_format(root, args.input_format)
}

enum InputSpec {
    Direct {
        root: Option<PathBuf>,
        format: CorpusFormat,
        analysis: DirectAnalysis,
        reader_config: CorpusReadConfig,
    },
    Prepared {
        artifact: PathBuf,
    },
}

enum DirectAnalysis {
    /// The plan is built once, so every execution and sample shares one
    /// protected-surface table.
    Vibrato {
        plan: Arc<VibratoPlan>,
        /// The plan's schema extended with the source annotations a TEI
        /// root carries, as `ling matches` binds it; `None` for other formats.
        tei_annotations: Option<TokenSchema>,
    },
    /// The source supplies its own tokens in this schema, as CoNLL-U does.
    Pretokenized(TokenSchema),
}

/// The schema a direct scan binds, the analyzer name binding diagnostics
/// use, and the tokenizer with whether it adds TEI annotations.
type DirectBinding<'a> = (TokenSchema, String, Option<(&'a VibratoPlan, bool)>);

impl DirectAnalysis {
    fn vibrato(plan: Arc<VibratoPlan>, format: CorpusFormat) -> Result<Self, CliError> {
        let tei_annotations = matches!(format, CorpusFormat::Tei | CorpusFormat::SoranohaTei)
            .then(|| lingrep_core::corpus::tei::annotated_schema(plan.schema()))
            .transpose()
            .map_err(CliError::corpus)?;
        Ok(Self::Vibrato {
            plan,
            tei_annotations,
        })
    }
}

/// Reopenable execution inputs and immutable resource bounds for TUI and
/// TUI workers. Stdin is single-use.
pub(crate) struct InteractiveExecution {
    input: InputSpec,
    config: ExecutionCliConfig,
    temp_budget: Arc<TempBudget>,
    stdin_opened: AtomicBool,
    sample_cancellation: CancellationFlag,
    #[cfg(unix)]
    sample_analyzer: Option<Result<PreparedPlaygroundAnalyzer, String>>,
}

const PLAYGROUND_TEXT_LIMIT: usize = 64 * 1024;

#[derive(Debug)]
pub(crate) struct StoredPlaygroundSentence {
    pub(crate) text: String,
    pub(crate) schema: TokenSchema,
    pub(crate) input: BoundSentenceInput,
}

#[cfg(unix)]
struct PreparedPlaygroundAnalyzer {
    plan: lingrep_cli_common::external_analyzer::ExternalPlan,
    limits: lingrep_core::execution::ExecutionLimits,
    cancel: CancellationFlag,
    projection: BoundProjection,
    worker: std::sync::Mutex<Option<PlaygroundWorker>>,
}

#[cfg(unix)]
struct PlaygroundWorker {
    session: lingrep_core::execution::ExternalAnalyzerSession,
    next_input: u64,
    sample: Option<(String, Arc<[BoundTokenSentence]>)>,
}

#[cfg(unix)]
impl PreparedPlaygroundAnalyzer {
    fn load(
        path: &Path,
        corpus: &lingrep_corpus::AnalyzerRecord,
        config: &ExecutionCliConfig,
        cancel: &CancellationFlag,
    ) -> Result<Self, CliError> {
        use lingrep_core::analysis::{ExtractionProfile, NormalizationPolicy, SegmentationMode};
        let mut config = config.clone();
        config.profile = match corpus.profile.as_str() {
            "tokenize" => ExtractionProfile::Tokenize,
            "syntax" => ExtractionProfile::Syntax,
            _ => ExtractionProfile::Morphology,
        };
        config.normalization = if corpus.normalization == "nfc" {
            NormalizationPolicy::Nfc
        } else {
            NormalizationPolicy::None
        };
        config.segmentation = if corpus.segmentation == "analyzer" {
            SegmentationMode::Analyzer
        } else {
            SegmentationMode::Input
        };
        let plan = lingrep_cli_common::external_analyzer::ExternalPlan::load(
            path,
            config.profile,
            config.segmentation,
            config.normalization,
        )
        .map_err(|error| CliError::InvalidArgs(error.to_string()))?;
        let record = lingrep_corpus::AnalyzerRecord::from_descriptor(&plan.descriptor);
        if record.semantic_identity != corpus.semantic_identity {
            return Err(CliError::InvalidArgs(format!(
                "sample analyzer differs from the corpus in {}. Restore the original sentence or supply the matching --sample-analyzer-config",
                corpus.differing_settings(&record).join(", ")
            )));
        }
        let projection = plan
            .schema
            .bind_projection(plan.schema.keys().iter().cloned())
            .map_err(CliError::corpus)?;
        Ok(Self {
            plan,
            projection,
            limits: config.limits,
            cancel: cancel.clone(),
            worker: std::sync::Mutex::new(None),
        })
    }

    fn analyze(&self, text: &str) -> Result<Arc<[BoundTokenSentence]>, CliError> {
        use lingrep_core::analysis::{InputUnitId, SegmentationMode, TextUnit, TextUnitKind};
        if text.len() > PLAYGROUND_TEXT_LIMIT {
            return Err(CliError::InvalidArgs(
                "Playground text exceeds 64 KiB".to_owned(),
            ));
        }
        let mut worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = worker.get_or_insert_with(|| PlaygroundWorker {
            session: self.plan.session(
                self.limits,
                Arc::new(|_| Ok(())),
                lingrep_core::execution::ExternalAdapterCancellation::from_flag(&self.cancel),
            ),
            next_input: 0,
            sample: None,
        });
        if let Some((sample, words)) = &active.sample
            && sample == text
        {
            return Ok(Arc::clone(words));
        }
        let kind = match self.plan.descriptor.segmentation() {
            SegmentationMode::Input => TextUnitKind::Sentence,
            SegmentationMode::Analyzer => TextUnitKind::Segment,
        };
        let id = InputUnitId::new(active.next_input);
        let input = TextUnit::admit(id, kind, text, self.plan.descriptor.normalization())
            .map_err(|error| CliError::InvalidArgs(format!("invalid sample text: {error:?}")))?;
        let batch = match active
            .session
            .analyze_bounded_batch(vec![input], &self.projection)
        {
            Ok(batch) => batch,
            Err(error) => {
                *worker = None;
                return Err(error.into());
            }
        };
        active.next_input = active
            .next_input
            .checked_add(1)
            .ok_or(lingrep_core::execution::ExecutionError::ResourceAccounting)?;
        let words: Arc<[_]> = batch
            .into_inputs()
            .into_vec()
            .into_iter()
            .flat_map(|input| input.into_parts().1.into_vec())
            .map(lingrep_core::analysis::AnalyzedSentence::into_words)
            .collect::<Vec<_>>()
            .into();
        active.sample = Some((text.to_owned(), Arc::clone(&words)));
        Ok(words)
    }
}

impl InteractiveExecution {
    pub(crate) fn new(
        args: &QueryInputArgs,
        config: &ExecutionCliConfig,
    ) -> Result<Self, CliError> {
        if let Some(artifact) = &args.corpus {
            return Ok(Self::from_input(
                InputSpec::Prepared {
                    artifact: artifact.clone(),
                },
                config,
            ));
        }

        if direct_format(args) == CorpusFormat::Conllu {
            return Self::direct(
                args,
                config,
                DirectAnalysis::Pretokenized(conllu::token_schema()),
            );
        }
        let dict_path = args.direct_dictionary_path()?;
        let dictionary_path = dict_path
            .to_str()
            .ok_or_else(|| CliError::Dictionary("dictionary path is not UTF-8".into()))?;
        let tokenizer = create_tokenizer_from_path(dictionary_path)
            .map_err(|error| CliError::Dictionary(error.to_string()))?;
        let plan = VibratoPlan::configured(
            tokenizer,
            &dict_path,
            [0; 32],
            lingrep_core::analysis::ExtractionProfile::Morphology,
            lingrep_core::analysis::SegmentationMode::Input,
            config.normalization,
        )
        .map_err(|error| CliError::Dictionary(format!("{error}: {}", error.source)))?;
        let analysis = DirectAnalysis::vibrato(Arc::new(plan), direct_format(args))?;
        Self::direct(args, config, analysis)
    }

    fn direct(
        args: &QueryInputArgs,
        config: &ExecutionCliConfig,
        analysis: DirectAnalysis,
    ) -> Result<Self, CliError> {
        let declared_stdin = args
            .root
            .as_ref()
            .is_some_and(|path| path.as_path() == Path::new("-"));
        let root = args
            .root
            .as_ref()
            .filter(|path| path.as_path() != Path::new("-"))
            .cloned();
        let format = direct_format(args);
        let (reader_config, _) = build_direct_reader_config(
            format,
            root.as_deref(),
            declared_stdin,
            &args.markdown,
            config,
        )?;
        Ok(Self::from_input(
            InputSpec::Direct {
                root,
                format,
                analysis,
                reader_config,
            },
            config,
        ))
    }

    fn from_input(input: InputSpec, config: &ExecutionCliConfig) -> Self {
        Self {
            input,
            config: config.clone(),
            temp_budget: Arc::new(TempBudget::new(config.max_temp_bytes)),
            stdin_opened: AtomicBool::new(false),
            sample_cancellation: CancellationFlag::new(),
            #[cfg(unix)]
            sample_analyzer: None,
        }
    }

    pub(crate) fn temp_budget(&self) -> Arc<TempBudget> {
        Arc::clone(&self.temp_budget)
    }

    pub(crate) fn is_reopenable(&self) -> bool {
        !matches!(self.input, InputSpec::Direct { root: None, .. })
    }

    /// Validate the selected source before an interactive caller mutates the
    /// terminal. Detail rescans still reopen it so each scan observes a fresh,
    /// canonical source.
    pub(crate) fn preflight(&self) -> Result<(), CliError> {
        if !self.is_reopenable() {
            return Err(CliError::InvalidArgs(
                "interactive execution requires a reopenable source".into(),
            ));
        }
        match &self.input {
            InputSpec::Prepared { artifact } => {
                let artifact = CorpusArtifact::open(artifact)?;
                let schema = artifact.token_schema()?;
                prepared_source(
                    &artifact,
                    full_projection(&schema)?,
                    Vec::new(),
                    DocumentLinkRequirements::default(),
                    None,
                )?;
            }
            InputSpec::Direct { analysis, .. } => {
                let (schema, _, _) = direct_binding(analysis);
                self.open_direct(Vec::new(), full_projection(&schema)?)?;
            }
        }
        Ok(())
    }

    pub(crate) fn is_prepared(&self) -> bool {
        matches!(self.input, InputSpec::Prepared { .. })
    }

    #[cfg(unix)]
    pub(crate) fn with_sample_analyzer(mut self, path: Option<&Path>) -> Self {
        if let (Some(path), InputSpec::Prepared { artifact }) = (path, &self.input) {
            self.sample_analyzer = Some(
                (|| {
                    let corpus = CorpusArtifact::open(artifact)?;
                    PreparedPlaygroundAnalyzer::load(
                        path,
                        corpus.analyzer(),
                        &self.config,
                        &self.sample_cancellation,
                    )
                })()
                .map_err(|error| error.to_string()),
            );
        }
        self
    }

    #[cfg(not(unix))]
    pub(crate) fn with_sample_analyzer(self, _path: Option<&Path>) -> Self {
        self
    }

    pub(crate) fn cancel_playground(&self) {
        self.sample_cancellation.cancel();
    }

    pub(crate) fn stored_sample(&self, ordinal: u64) -> Result<StoredPlaygroundSentence, CliError> {
        let InputSpec::Prepared { artifact } = &self.input else {
            return Err(CliError::InvalidArgs(
                "open a prepared corpus to load stored analysis".to_owned(),
            ));
        };
        let artifact = CorpusArtifact::open(artifact)?;
        let schema = artifact.token_schema()?;
        let limit = self.config.limits.max_tokenized_bytes;
        let words = artifact
            .token_reader()?
            .sentence_attributes_bounded(ordinal, limit)?
            .ok_or_else(|| {
                CliError::InvalidArgs("stored analysis exceeds the Playground limit".to_owned())
            })?;
        let provenance = artifact.provenance_reader()?;
        let text = provenance
            .block_on(provenance.view().sentence_analysis_bounded(
                lingrep_corpus::SentenceId::new(ordinal),
                PLAYGROUND_TEXT_LIMIT,
            ))?
            .ok_or_else(|| {
                CliError::InvalidArgs(
                    "stored sentence text exceeds the Playground limit".to_owned(),
                )
            })?
            .text;
        let graph = artifact.enhanced_graph_observation(ordinal)?.map_or(
            EnhancedGraphInput::NotRequested,
            EnhancedGraphInput::Observation,
        );
        let input = BoundSentenceInput::new(words, graph);
        if input.resident_bytes().is_none_or(|bytes| bytes > limit) {
            return Err(CliError::InvalidArgs(
                "stored analysis exceeds the Playground limit".to_owned(),
            ));
        }
        Ok(StoredPlaygroundSentence {
            text,
            schema,
            input,
        })
    }

    pub(crate) fn analyze_edited_sample(
        &self,
        text: &str,
    ) -> Result<Arc<[BoundTokenSentence]>, CliError> {
        #[cfg(unix)]
        if let Some(analyzer) = &self.sample_analyzer {
            return match analyzer {
                Ok(analyzer) => analyzer.analyze(text),
                Err(error) => Err(CliError::InvalidArgs(error.clone())),
            };
        }
        #[cfg(not(unix))]
        let _ = text;
        Err(CliError::InvalidArgs(
            "restore the original sentence to use stored tokens, or start explore with a matching --sample-analyzer-config".to_owned()
        ))
    }

    pub(crate) fn tokenize_sample(&self, text: &str) -> Result<Vec<TokenInfo>, CliError> {
        match &self.input {
            InputSpec::Direct {
                analysis: DirectAnalysis::Vibrato { plan, .. },
                ..
            } => Ok(plan.tokenize(text)),
            InputSpec::Direct {
                analysis: DirectAnalysis::Pretokenized(_),
                ..
            } => Err(CliError::InvalidArgs(
                "playground sample execution is unavailable: CoNLL-U input is pretokenized and supplies no tokenizer"
                    .into(),
            )),
            InputSpec::Prepared { .. } => Err(CliError::InvalidArgs(
                "playground sample execution is unavailable: prepared artifacts do not retain a tokenizer"
                    .into(),
            )),
        }
    }

    pub(crate) fn execute<S>(
        &self,
        matcher: &CompiledCatalog,
        cancellation: &CancellationFlag,
        sink: &mut S,
        progress: &mut impl FnMut(ExecutionProgress, &S),
    ) -> Result<RunOutcome, CliError>
    where
        S: MatchSink,
    {
        let pool = build_worker_pool(self.config.workers)?;
        let division_kinds = matcher.lookaround_division_kinds();
        // Either source is opened after binding, because its rows are projected
        // through the bound catalog. A prepared artifact binds to its stored
        // schema, which depends on the analyzer that wrote it.
        let (source, schema, bound, plan) = match &self.input {
            InputSpec::Prepared { artifact } => {
                let artifact = CorpusArtifact::open(artifact)?;
                let schema = artifact.token_schema()?;
                let analyzer_name = crate::attribute_binding::analyzer_name(artifact.analyzer());
                let bound = bind(matcher, &schema, &analyzer_name)?;
                let source = prepared_source(
                    &artifact,
                    bound.projection().clone(),
                    division_kinds,
                    matcher.document_link_requirements(),
                    Some(Arc::clone(&pool)),
                )?;
                (source, schema, bound, None)
            }
            InputSpec::Direct { analysis, .. } => {
                if matcher.requires_document_relations() {
                    return Err(CliError::InvalidArgs(
                        "interactive document relation queries require --corpus".into(),
                    ));
                }
                let (schema, name, plan) = direct_binding(analysis);
                let bound = bind(matcher, &schema, &name)?;
                let source = self.open_direct(division_kinds, bound.projection().clone())?;
                (source, schema, bound, plan)
            }
        };
        let limits = self.config.limits;
        // Lanes rather than one session, for the same reason `matches` uses
        // them: this pool is idle while tokenization runs, and an interactive
        // surface is the one that feels it.
        let binding: AnalysisBinding<Box<dyn AnalyzerSession + '_>> = match plan {
            None => AnalysisBinding::Prepared(schema),
            Some((plan, false)) => AnalysisBinding::Session(Box::new(AnalyzerLanes::new(
                plan,
                self.config.workers,
                &pool,
            ))),
            Some((plan, true)) => {
                AnalysisBinding::Session(Box::new(AnnotatedAnalysisSession::new(
                    AnalyzerLanes::new(plan, self.config.workers, &pool),
                    schema,
                    limits.max_tokenized_bytes,
                )))
            }
        };
        execute_analyzed(
            ExecutionRun {
                binding,
                catalog: &bound,
                limits,
                logical_batch_sentences: self.config.limits.max_stage_sentences,
                admission: &SentenceAdmission::All,
                publication: PolicySelection::Apply.into(),
            },
            source,
            &pool,
            cancellation,
            sink,
            progress,
        )
        .map_err(CliError::from)
    }

    /// Opens the direct source with `projection` selecting the attributes
    /// kept from pretokenized rows. Stdin opens once.
    fn open_direct(
        &self,
        division_kinds: Vec<compact_str::CompactString>,
        projection: BoundProjection,
    ) -> Result<BoxQuerySource, CliError> {
        let InputSpec::Direct {
            root,
            format,
            reader_config,
            ..
        } = &self.input
        else {
            return Err(CliError::InvalidArgs(
                "a prepared corpus has no direct source".into(),
            ));
        };
        if root.is_none() && self.stdin_opened.swap(true, Ordering::AcqRel) {
            return Err(CliError::InvalidArgs(
                "stdin cannot be reopened for another interactive scan".into(),
            ));
        }
        let spec = CorpusSourceSpec {
            lookaround_divisions: division_kinds,
            ..CorpusSourceSpec::new(SourceProfile::Interactive, projection)
        };
        let (source, _) = open_direct_sentence_stream(
            root.as_deref(),
            reader_config.clone(),
            *format,
            spec,
            &self.config,
        )?;
        Ok(source)
    }
}

fn direct_binding(analysis: &DirectAnalysis) -> DirectBinding<'_> {
    match analysis {
        DirectAnalysis::Vibrato {
            plan,
            tei_annotations,
        } => (
            tei_annotations
                .clone()
                .unwrap_or_else(TokenSchema::unidic_morphology),
            "vibrato morphology".to_owned(),
            Some((plan.as_ref(), tei_annotations.is_some())),
        ),
        DirectAnalysis::Pretokenized(schema) => (
            schema.clone(),
            crate::attribute_binding::analyzer_name(
                &lingrep_corpus::AnalyzerRecord::from_descriptor(&conllu::analyzer_descriptor()),
            ),
            None,
        ),
    }
}

fn full_projection(schema: &TokenSchema) -> Result<BoundProjection, CliError> {
    schema
        .bind_projection(schema.keys().iter().cloned())
        .map_err(|error| CliError::Parse(error.to_string()))
}

fn prepared_source(
    artifact: &CorpusArtifact,
    projection: BoundProjection,
    division_kinds: Vec<compact_str::CompactString>,
    document_relations: DocumentLinkRequirements,
    decode_pool: Option<Arc<rayon::ThreadPool>>,
) -> Result<BoxQuerySource, CliError> {
    let spec = CorpusSourceSpec {
        lookaround_divisions: division_kinds,
        document_relations,
        decode_pool,
        ..CorpusSourceSpec::new(SourceProfile::Interactive, projection)
    };
    Ok(Box::new(open_prepared_sentence_stream(artifact, &spec)?))
}

/// Binds `matcher` to `schema`, projecting the attributes it executes on and
/// the surface attributes `schema` carries for the rendered views.
fn bind(
    matcher: &CompiledCatalog,
    schema: &TokenSchema,
    schema_name: &str,
) -> Result<BoundCatalog, CliError> {
    matcher
        .bind_with_projection(
            schema,
            matcher
                .execution_attributes()
                .into_iter()
                .chain(display_surface_attributes(schema)),
        )
        .map_err(|error| crate::attribute_binding::bind_refusal(&error, schema_name))
}

#[cfg(test)]
fn test_config() -> ExecutionCliConfig {
    ExecutionCliConfig {
        traversal: Default::default(),
        normalization: lingrep_core::analysis::NormalizationPolicy::Nfc,
        analyzer: crate::cli::AnalyzerCliConfig::Vibrato,
        profile: lingrep_core::analysis::ExtractionProfile::Morphology,
        segmentation: lingrep_core::analysis::SegmentationMode::Input,
        limits: ExecutionLimits::default(),
        max_temp_bytes: 1024 * 1024,
        workers: 1,
        adapter_workers: None,
        progress: crate::cli::ProgressMode::Never,
        diagnostic_format: crate::cli::DiagnosticFormat::Human,
        stderr: crate::terminal::RunStderr::new(std::io::stderr()),
    }
}

/// An execution over the tracked CoNLL-U fixture, opened the way `explore`
/// opens a root named on the command line.
#[cfg(test)]
pub(crate) fn conllu_test_execution() -> Arc<InteractiveExecution> {
    let input = QueryInputArgs {
        dict_path: None,
        corpus: None,
        root: Some(PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/psycholinguistics.conllu"
        ))),
        markdown: lingrep_cli_common::MarkdownReaderArgs::default(),
        input_format: None,
    };
    Arc::new(InteractiveExecution::new(&input, &test_config()).expect("open the CoNLL-U fixture"))
}

#[cfg(test)]
pub(crate) fn direct_test_execution(text: &str) -> (tempfile::TempDir, Arc<InteractiveExecution>) {
    direct_test_execution_of("fixture.md", None, text)
}

/// An execution over one file named `file_name` holding `text`, read as
/// `input_format` and tokenized by the miniature dictionary.
#[cfg(test)]
fn direct_test_execution_of(
    file_name: &str,
    input_format: Option<CorpusFormat>,
    text: &str,
) -> (tempfile::TempDir, Arc<InteractiveExecution>) {
    let directory = tempfile::tempdir().expect("temporary direct corpus");
    std::fs::write(directory.path().join(file_name), text).expect("write direct corpus");
    let input = QueryInputArgs {
        dict_path: None,
        corpus: None,
        root: Some(directory.path().to_path_buf()),
        markdown: lingrep_cli_common::MarkdownReaderArgs::default(),
        input_format,
    };
    let config = test_config();
    static PLAN: OnceLock<Arc<VibratoPlan>> = OnceLock::new();
    let plan = Arc::clone(PLAN.get_or_init(|| {
        let mini = lingrep_core::testing::MiniDictionary::new();
        let dictionary_path = mini
            .path()
            .to_str()
            .expect("miniature dictionary path must be UTF-8");
        let dictionary =
            load_dictionary_data(dictionary_path).expect("load miniature test dictionary");
        Arc::new(
            VibratoPlan::configured(
                create_tokenizer(&dictionary).expect("create miniature test tokenizer"),
                mini.path(),
                [0; 32],
                lingrep_core::analysis::ExtractionProfile::Morphology,
                lingrep_core::analysis::SegmentationMode::Input,
                config.normalization,
            )
            .expect("the miniature dictionary lexicon enumerates"),
        )
    }));
    let analysis = DirectAnalysis::vibrato(plan, direct_format(&input)).unwrap();
    let execution = InteractiveExecution::direct(&input, &config, analysis).unwrap();
    (directory, Arc::new(execution))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_test_fixtures_reuse_the_immutable_plan() {
        let (_first_directory, first) = direct_test_execution("猫。\n");
        let (_second_directory, second) = direct_test_execution("犬。\n");

        let InputSpec::Direct {
            analysis: DirectAnalysis::Vibrato {
                plan: first_plan, ..
            },
            ..
        } = &first.input
        else {
            panic!("direct fixture must retain a plan");
        };
        let InputSpec::Direct {
            analysis: DirectAnalysis::Vibrato {
                plan: second_plan, ..
            },
            ..
        } = &second.input
        else {
            panic!("direct fixture must retain a plan");
        };

        assert!(Arc::ptr_eq(first_plan, second_plan));
    }

    #[derive(Default)]
    struct Recorded(Vec<(String, u64)>);

    impl MatchSink for Recorded {
        type Error = lingrep_core::execution::ExecutionError;

        fn push(
            &mut self,
            location: &lingrep_core::execution::SentenceLocation,
            _sentence: &dyn lingrep_core::token_match::TokenSequence,
            matches: &[lingrep_core::fsm::Match],
        ) -> Result<lingrep_core::execution::SinkControl, lingrep_core::execution::ExecutionError>
        {
            self.0.extend(matches.iter().map(|matched| {
                (
                    matched.pattern.to_string(),
                    location.document_sentence_ordinal,
                )
            }));
            Ok(lingrep_core::execution::SinkControl::Continue {
                records_emitted: matches.len(),
            })
        }

        fn finish_batch(&mut self) -> Result<(), lingrep_core::execution::ExecutionError> {
            Ok(())
        }
    }

    #[test]
    fn direct_scans_read_division_lookaround_windows() {
        let (_directory, execution) = direct_test_execution(
            "# First\n\n猫が鳥を見る。\n犬も見る。\n\n鳥が猫を見る。\n\n# Second\n\n犬が来る。\n",
        );
        let matcher = crate::tui::compile_catalog_source(
            "scoped.lx",
            "pattern section := [] $ followed_by([], within=section).\n\
             pattern paragraph := [] $ followed_by([], within=paragraph).",
        )
        .unwrap();
        let mut sink = Recorded::default();
        execution
            .execute(
                &matcher,
                &CancellationFlag::new(),
                &mut sink,
                &mut |_, _| {},
            )
            .unwrap();
        sink.0.sort();
        assert_eq!(
            sink.0,
            [
                ("paragraph".to_owned(), 0),
                ("section".to_owned(), 0),
                ("section".to_owned(), 1),
            ]
        );
    }

    #[test]
    fn playground_samples_use_direct_tokenizer_and_reject_prepared_mode() {
        let (_directory, execution) = direct_test_execution("猫。\n");
        let tokens = execution
            .tokenize_sample("猫。")
            .expect("direct sample tokenization");
        assert_eq!(tokens[0].orth(), Some("猫"));

        let mut prepared = Arc::try_unwrap(execution)
            .ok()
            .expect("sole execution owner");
        prepared.input = InputSpec::Prepared {
            artifact: PathBuf::from("unused.lingcorpus"),
        };
        let error = prepared
            .tokenize_sample("猫。")
            .expect_err("prepared sample tokenization must be unavailable");
        assert!(
            error
                .to_string()
                .contains("prepared artifacts do not retain a tokenizer"),
            "{error}"
        );
    }
    /// Records every published match with its sentence, so two scans can be
    /// compared on complete `Match` values.
    #[derive(Default)]
    struct RecordedMatches(Vec<(u64, lingrep_core::fsm::Match)>);

    impl MatchSink for RecordedMatches {
        type Error = lingrep_core::execution::ExecutionError;

        fn push(
            &mut self,
            location: &lingrep_core::execution::SentenceLocation,
            _sentence: &dyn lingrep_core::token_match::TokenSequence,
            matches: &[lingrep_core::fsm::Match],
        ) -> Result<lingrep_core::execution::SinkControl, lingrep_core::execution::ExecutionError>
        {
            self.0.extend(
                matches
                    .iter()
                    .map(|matched| (location.corpus_sentence_ordinal, matched.clone())),
            );
            Ok(lingrep_core::execution::SinkControl::Continue {
                records_emitted: matches.len(),
            })
        }

        fn finish_batch(&mut self) -> Result<(), lingrep_core::execution::ExecutionError> {
            Ok(())
        }
    }

    fn scan(execution: &InteractiveExecution, matcher: &CompiledCatalog) -> RecordedMatches {
        let mut sink = RecordedMatches::default();
        execution
            .execute(matcher, &CancellationFlag::new(), &mut sink, &mut |_, _| {})
            .expect("scan");
        sink
    }

    #[test]
    fn prepared_scans_bind_the_schema_the_artifact_stores() {
        let directory = tempfile::tempdir().expect("temporary artifact directory");
        let request = crate::commands::corpus::BuildRequest {
            root: PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/psycholinguistics.conllu"
            )),
            output: Some(directory.path().join("fixture.lingcorpus")),
            dict_path: None,
            markdown: lingrep_cli_common::MarkdownReaderArgs::default()
                .resolve()
                .expect("default Markdown reader settings"),
            input_format: Some(CorpusFormat::Conllu),
            token_labels: None,
        };
        let artifact = crate::commands::corpus::ensure_artifact(
            &request,
            &test_config(),
            &crate::terminal::TerminalArbiter::new(),
            true,
            crate::commands::corpus::PublicationRole::IntermediateCommit,
            crate::presentation::OutputMode::Jsonl,
        )
        .expect("build the CoNLL-U artifact")
        .expect("the build was not cancelled")
        .into_path();
        let prepared =
            InteractiveExecution::from_input(InputSpec::Prepared { artifact }, &test_config());
        let matcher = crate::tui::compile_catalog_source(
            "dependency.lx",
            "pattern object := (?<noun> [upos=NOUN]) [] (?<verb> [upos=VERB])\n  \
             where $verb -[obj]-> $noun.",
        )
        .unwrap();

        let expected = scan(&conllu_test_execution(), &matcher);
        assert!(
            !expected.0.is_empty(),
            "the fixture has an object dependency"
        );
        assert_eq!(scan(&prepared, &matcher).0, expected.0);
    }

    #[test]
    fn a_direct_scan_built_from_the_command_line_analyzes_nfc_text() {
        let directory = tempfile::tempdir().expect("temporary direct corpus");
        std::fs::write(directory.path().join("a.md"), "猫。\n").expect("write direct corpus");
        let dictionary = lingrep_core::testing::MiniDictionary::new();
        let input = input_args(
            Some(directory.path().to_path_buf()),
            Some(dictionary.path().to_path_buf()),
        );
        let execution =
            InteractiveExecution::new(&input, &test_config()).expect("build the direct execution");
        let matcher = crate::tui::compile_catalog_source("any.lx", "pattern any := [].").unwrap();

        let recorded = scan(&execution, &matcher);

        assert!(!recorded.0.is_empty());
    }

    #[test]
    fn direct_tei_scans_bind_the_source_annotations() {
        let (_directory, execution) = direct_test_execution_of(
            "a.xml",
            Some(CorpusFormat::Tei),
            "<TEI xmlns='http://www.tei-c.org/ns/1.0'><text><body>\
             <p><ruby><rb>猫</rb><rt>ねこ</rt></ruby>が鳥を見る。</p></body></text></TEI>",
        );
        let matcher =
            crate::tui::compile_catalog_source("ruby.lx", "pattern ruby := [tei.ruby has ねこ].")
                .unwrap();

        let recorded = scan(&execution, &matcher);
        let spans = recorded
            .0
            .iter()
            .map(|(sentence, matched)| (*sentence, matched.start, matched.end))
            .collect::<Vec<_>>();
        assert_eq!(spans, [(0, 0, 1)]);
    }

    /// Runs the `ling matches` session over `input`, or over `corpus` when
    /// given, and records every published match with its sentence. The session
    /// binds the attributes an explore scan binds over `schema`, because bound
    /// graph nodes carry the projected attributes.
    fn matches_session_scan(
        input: &QueryInputArgs,
        corpus: Option<&Path>,
        schema: &TokenSchema,
        source: &str,
    ) -> Vec<(u64, lingrep_core::fsm::Match)> {
        use crate::commands::query_resolution::{
            MatchingQuerySession, MatchingQuerySpec, MatchingRunOutcome, QueryProjection,
            QuerySampling, SentenceVisits,
        };
        let compiled = lingrep_core::fsm::compile_catalog(
            lingrep_core::fsm::PatternSource::named("equivalence.lx", source),
            lingrep_core::fsm::CompileLimits::default(),
        )
        .expect("compile the equivalence catalog");
        let explored_attributes = compiled
            .matcher
            .execution_attributes()
            .into_iter()
            .chain(display_surface_attributes(schema))
            .collect::<Vec<_>>();
        let config = test_config();
        let terminal = crate::terminal::TerminalArbiter::new();
        let session = MatchingQuerySession::open(
            MatchingQuerySpec {
                input,
                selected_corpus: corpus,
                compiled: &compiled,
                projection: QueryProjection {
                    selected: &explored_attributes,
                    additional: &[],
                    all: false,
                },
                scope_clause: None,
                document: None,
                exclude_sentences: None,
                profile: SourceProfile::Matching(crate::protocol::query::QueryMode::Matches),
                char_offsets: true,
                metadata_projection: None,
                sampling: QuerySampling::None,
                sentence_visits: SentenceVisits::Candidates,
                needs_provenance: false,
            },
            &config,
            &terminal,
        )
        .expect("open the matches session");
        let mut sink = RecordedMatches::default();
        let outcome = session
            .execute(
                PolicySelection::Apply,
                &config,
                &terminal,
                &mut sink,
                &mut |_, _| {},
            )
            .expect("run the matches session");
        assert!(matches!(outcome, MatchingRunOutcome::Completed(_)));
        sink.0
    }

    fn build_artifact(
        root: &Path,
        input_format: CorpusFormat,
        dict_path: Option<PathBuf>,
        output: &Path,
    ) -> PathBuf {
        let request = crate::commands::corpus::BuildRequest {
            root: root.to_path_buf(),
            output: Some(output.to_path_buf()),
            dict_path,
            markdown: lingrep_cli_common::MarkdownReaderArgs::default()
                .resolve()
                .expect("default Markdown reader settings"),
            input_format: Some(input_format),
            token_labels: None,
        };
        crate::commands::corpus::ensure_artifact(
            &request,
            &test_config(),
            &crate::terminal::TerminalArbiter::new(),
            true,
            crate::commands::corpus::PublicationRole::IntermediateCommit,
            crate::presentation::OutputMode::Jsonl,
        )
        .expect("build the artifact")
        .expect("the build was not cancelled")
        .into_path()
    }

    fn input_args(root: Option<PathBuf>, dict_path: Option<PathBuf>) -> QueryInputArgs {
        QueryInputArgs {
            dict_path,
            corpus: None,
            root,
            markdown: lingrep_cli_common::MarkdownReaderArgs::default(),
            input_format: None,
        }
    }

    const MARKDOWN_EQUIVALENCE: &str = "# First\n\n猫が鳥を見る。\n犬も見る。\n\n\
        鳥が猫を見る。\n\n# Second\n\n犬が来る。\n";
    const MARKDOWN_CATALOG: &str = "pattern pair := (?<first> []) (?<second> []).\n\
        pattern section := [] $ followed_by([], within=section).\n\
        pattern paragraph := [] $ followed_by([], within=paragraph).";
    const CONLLU_CATALOG: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../patterns/processing/reading-predictors.lx"
    ));

    #[test]
    fn explore_scans_publish_the_matches_session_values_over_direct_markdown() {
        let (directory, execution) = direct_test_execution(MARKDOWN_EQUIVALENCE);
        let dictionary = lingrep_core::testing::MiniDictionary::new();
        let input = input_args(
            Some(directory.path().to_path_buf()),
            Some(dictionary.path().to_path_buf()),
        );
        let matcher = crate::tui::compile_catalog_source("equivalence.lx", MARKDOWN_CATALOG)
            .expect("compile the equivalence catalog");

        let expected = matches_session_scan(
            &input,
            None,
            &TokenSchema::unidic_morphology(),
            MARKDOWN_CATALOG,
        );
        assert!(expected.len() > 3, "the fixture matches every pattern");
        assert_eq!(scan(&execution, &matcher).0, expected);
    }

    #[test]
    fn explore_scans_publish_the_matches_session_values_over_prepared_markdown() {
        let directory = tempfile::tempdir().expect("temporary corpus directory");
        let root = directory.path().join("root");
        std::fs::create_dir(&root).expect("create the corpus root");
        std::fs::write(root.join("fixture.md"), MARKDOWN_EQUIVALENCE).expect("write the corpus");
        let dictionary = lingrep_core::testing::MiniDictionary::new();
        let artifact = build_artifact(
            &root,
            CorpusFormat::Markdown,
            Some(dictionary.path().to_path_buf()),
            &directory.path().join("fixture.lingcorpus"),
        );
        let prepared = InteractiveExecution::from_input(
            InputSpec::Prepared {
                artifact: artifact.clone(),
            },
            &test_config(),
        );
        let matcher = crate::tui::compile_catalog_source("equivalence.lx", MARKDOWN_CATALOG)
            .expect("compile the equivalence catalog");

        let expected = matches_session_scan(
            &input_args(None, None),
            Some(&artifact),
            &TokenSchema::unidic_morphology(),
            MARKDOWN_CATALOG,
        );
        assert!(expected.len() > 3, "the fixture matches every pattern");
        assert_eq!(scan(&prepared, &matcher).0, expected);
    }

    #[test]
    fn explore_scans_publish_the_matches_session_values_over_conllu() {
        let fixture = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/psycholinguistics.conllu"
        ));
        let directory = tempfile::tempdir().expect("temporary artifact directory");
        let artifact = build_artifact(
            &fixture,
            CorpusFormat::Conllu,
            None,
            &directory.path().join("fixture.lingcorpus"),
        );
        let prepared = InteractiveExecution::from_input(
            InputSpec::Prepared {
                artifact: artifact.clone(),
            },
            &test_config(),
        );
        let matcher = crate::tui::compile_catalog_source("equivalence.lx", CONLLU_CATALOG)
            .expect("compile the equivalence catalog");

        let direct = matches_session_scan(
            &input_args(Some(fixture), None),
            None,
            &conllu::token_schema(),
            CONLLU_CATALOG,
        );
        assert!(
            direct
                .iter()
                .any(|(_, matched)| !matched.graph_bindings.is_empty()),
            "the fixture binds a dependency edge"
        );
        assert_eq!(scan(&conllu_test_execution(), &matcher).0, direct);
        let prepared_expected = matches_session_scan(
            &input_args(None, None),
            Some(&artifact),
            &conllu::token_schema(),
            CONLLU_CATALOG,
        );
        assert_eq!(prepared_expected, direct);
        assert_eq!(scan(&prepared, &matcher).0, prepared_expected);
    }

    #[test]
    fn playground_samples_reject_pretokenized_input_by_name() {
        let error = conllu_test_execution()
            .tokenize_sample("猫。")
            .expect_err("CoNLL-U input supplies no tokenizer");
        assert!(
            error.to_string().contains("CoNLL-U input is pretokenized"),
            "{error}"
        );
    }
}
