use std::{
    collections::VecDeque,
    fs::File,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as StdMutex},
};

use lingrep_core::{
    analysis::{
        AnalyzerLanes, AnalyzerPlan, AnalyzerSession, ExtractionProfile, InputUnitId,
        NormalizationPolicy, SegmentationMode, TextUnit, VibratoPlan,
    },
    corpus::{
        AdmittedCorpus, AdmittedCorpusEvent, CorpusDiscovery, CorpusEvent, CorpusReadConfig,
        DiscoveryReport, InputFormat, MarkdownReaderConfig, SectionPolicy, SourceDocument,
        resolve_input_format, stream_input_events,
    },
    execution::{BoundedRecordReader, DEFAULT_MAX_INPUT_RECORD_BYTES},
    spill::TempBudget,
    token_match::{TokenAttributeIndex, TokenInfoSentence},
};
use lingrep_corpus::build_window::{BuildEntry, read_build_window, replay_build_window};
use lingrep_corpus::{
    AdmissionIdentity, AnalysisIdentity, AnalysisInputs, BuildConfig, CorpusArtifact,
    CorpusBuilder, CorpusError, DictionaryFingerprint, IdentityError, ObservedSources,
    PreparedTokenReader, ProvenanceView, ReaderIdentity, SiblingScan, SourceObservation,
    TrustClass, artifact_bytes, canonical_artifact_path, containing_directory,
    derive_analysis_identity, foreign_entries, format_identity, is_older_format,
    parse_artifact_name,
};
use rayon::ThreadPool;
use tokio::sync::{Mutex, watch};

use crate::server_context::ServerContext;

const ARTIFACT_TEMP_BUDGET: u64 = 64 * 1024 * 1024 * 1024;

const BUILD_WINDOW_EVENTS: usize = lingrep_core::execution::DEFAULT_MAX_STAGE_SENTENCES;

const BUILD_WINDOW_BYTES: usize = lingrep_core::execution::DEFAULT_MAX_STAGE_INPUT_BYTES;
pub const CORPUS_DECODE_CHUNK: usize = 128;

/// Resolves a server reader configuration from the supplied format and Markdown options.
pub fn read_config(
    path: &Path,
    override_format: Option<lingrep_core::corpus::CorpusFormat>,
    markdown: MarkdownReaderConfig,
) -> CorpusReadConfig {
    CorpusReadConfig::new(
        resolve_input_format(Some(path), override_format),
        markdown.recover_conversion_artifacts(),
    )
}

/// The normalization every `lingrep-web` build admits under.
///
/// Named once because it is two separate identity inputs — the reader's, and
/// the analyzer descriptor's — and two literals that must agree is one literal
/// waiting to disagree. It is `ling corpus build`'s Vibrato default, so the two
/// name one artifact for one root.
const BUILD_NORMALIZATION: NormalizationPolicy = NormalizationPolicy::None;

/// The identity of reading `config`, as `ling` derives it.
fn build_reader_identity(config: &CorpusReadConfig) -> ReaderIdentity {
    ReaderIdentity::derive(config, BUILD_NORMALIZATION)
}

/// The default section policy, for the artifact-backed constructors that read
/// no Markdown at all.
fn default_markdown() -> MarkdownReaderConfig {
    MarkdownReaderConfig::new(SectionPolicy::default())
}

fn classify<E: std::fmt::Display>(
    category: CacheFailureCategory,
    context: &'static str,
) -> impl FnOnce(E) -> CacheFailureCategory {
    move |error| {
        tracing::warn!(context, cause = %error, ?category, "corpus artifact step failed");
        category
    }
}

fn stopped(context: &'static str) -> CacheFailureCategory {
    tracing::info!(context, "corpus artifact build stopped on request");
    CacheFailureCategory::Cache
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CorpusIdentity(String);

impl CorpusIdentity {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheFailureCategory {
    Configuration,
    Dictionary,
    Corpus,
    Cache,
    Corruption,
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheReadiness {
    Checking,
    Building { lines_processed: u64 },
    Ready { identity: CorpusIdentity },
    Failed { category: CacheFailureCategory },
}

enum CacheLifecycle {
    Idle,
    Building {
        rebuild: bool,
        lines_processed: u64,
    },
    Ready {
        identity: CorpusIdentity,
        artifact: Arc<CorpusArtifact>,
        on_corruption: OnCorruption,
        tokens: Arc<PreparedTokenReader>,
    },
    Failed {
        category: CacheFailureCategory,
    },
}

impl CacheLifecycle {
    fn readiness(&self) -> CacheReadiness {
        match self {
            Self::Idle => CacheReadiness::Checking,
            Self::Building {
                lines_processed, ..
            } => CacheReadiness::Building {
                lines_processed: *lines_processed,
            },
            Self::Ready { identity, .. } => CacheReadiness::Ready {
                identity: identity.clone(),
            },
            Self::Failed { category } => CacheReadiness::Failed {
                category: *category,
            },
        }
    }
}

enum OnCorruption {
    Keep,
    Rebuild,
    Discard,
}

/// Caches provenance by artifact instance; rebuilding preserves analysis identity.
#[derive(Default)]
pub struct ProvenanceCache {
    view: crate::corpus_context::Memo<Arc<CorpusArtifact>, Arc<ProvenanceView>>,
}

impl ProvenanceCache {
    async fn get_or_open(
        &self,
        artifact: &Arc<CorpusArtifact>,
    ) -> Result<Arc<ProvenanceView>, CorpusError> {
        let opened = Arc::clone(artifact);
        crate::corpus_context::detached_memo(&self.view, Arc::clone(artifact), Arc::ptr_eq, {
            move || async move { opened.provenance_view().await.map(Arc::new) }
        })
        .await
    }

    async fn seed(&self, artifact: Arc<CorpusArtifact>, view: Arc<ProvenanceView>) {
        *self.view.lock().await = Some((artifact, view));
    }
}

pub(crate) type MetadataSummaryMemo = crate::corpus_context::Memo<
    Arc<CorpusArtifact>,
    crate::question_corpus::MetadataSummaryOutcome,
>;

#[derive(Clone)]
pub struct ReadyCorpus {
    pub identity: CorpusIdentity,
    pub artifact: Arc<CorpusArtifact>,
    pub pool: Arc<ThreadPool>,
    tokens: Arc<PreparedTokenReader>,
    provenance: Arc<ProvenanceCache>,
    metadata_summary: MetadataSummaryMemo,
    inventory:
        crate::corpus_context::Memo<Arc<CorpusArtifact>, Arc<crate::conllu_fields::Inventory>>,
    annotation_keys: crate::corpus_context::Memo<Arc<CorpusArtifact>, Vec<String>>,
}

impl std::fmt::Debug for ReadyCorpus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReadyCorpus")
            .field("identity", &self.identity)
            .field("analysis_identity", self.artifact.analysis_identity())
            .finish_non_exhaustive()
    }
}

impl ReadyCorpus {
    pub(crate) async fn annotations(
        &self,
        store: &crate::state::RequestStore,
    ) -> Result<Arc<crate::conllu_fields::Inventory>, CorpusError> {
        let reader = self.tokens.clone();
        let store = store.clone();
        crate::corpus_context::detached_memo(
            &self.inventory,
            self.artifact.clone(),
            Arc::ptr_eq,
            move || async move {
                let permit = store.coordinators.acquire_scan_permit().await;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    crate::conllu_fields::inventory(&reader).map(Arc::new)
                })
                .await
                .map_err(|e| CorpusError::Io(std::io::Error::other(e)))?
            },
        )
        .await
    }

    pub(crate) async fn completion_keys(
        &self,
        schema: &lingrep_core::token_match::TokenSchema,
    ) -> Vec<String> {
        let mut keys: Vec<_> = schema.keys().iter().map(ToString::to_string).collect();
        if crate::conllu_fields::RAW
            .iter()
            .all(|k| schema.keys().contains(k))
        {
            let reader = self.tokens.clone();
            let observed = crate::corpus_context::detached_memo(
                &self.annotation_keys,
                self.artifact.clone(),
                Arc::ptr_eq,
                move || async move {
                    tokio::task::spawn_blocking(move || crate::conllu_fields::sample(&reader))
                        .await
                        .map_err(|e| CorpusError::Io(std::io::Error::other(e)))
                },
            )
            .await
            .unwrap_or_default();
            for key in observed {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    pub fn from_artifact(
        identity: CorpusIdentity,
        artifact: CorpusArtifact,
        pool: Arc<ThreadPool>,
    ) -> Result<Self, CorpusError> {
        let tokens = Arc::new(artifact.token_reader()?);
        Ok(Self {
            identity,
            artifact: Arc::new(artifact),
            pool,
            tokens,
            provenance: Arc::new(ProvenanceCache::default()),
            metadata_summary: MetadataSummaryMemo::default(),
            inventory: Arc::default(),
            annotation_keys: Arc::default(),
        })
    }

    /// The language tag the corpus's analyzer records for its text: `ja` for a Japanese
    /// analyzer, `und` when the analysis does not state one.
    pub fn language(&self) -> &str {
        &self.artifact.analyzer().language_policy
    }

    pub(crate) fn metadata_summary_cache(&self) -> &MetadataSummaryMemo {
        &self.metadata_summary
    }

    pub fn sentence_count(&self) -> Result<u64, CorpusError> {
        Ok(self.tokens.sentence_count())
    }

    /// This corpus's provenance view, opened once and shared thereafter.
    ///
    /// Prefer this to `self.artifact.provenance_view()` on any per-request
    /// path: the uncached call revalidates the whole artifact, which is the
    /// cost [`ProvenanceCache`] exists to pay only once.
    pub async fn provenance(&self) -> Result<Arc<ProvenanceView>, CorpusError> {
        self.provenance.get_or_open(&self.artifact).await
    }

    pub fn reader(&self) -> Result<CorpusReader, CorpusReadError> {
        Ok(CorpusReader {
            identity: self.identity.clone(),
            tokens: Arc::clone(&self.tokens),
            pool: Arc::clone(&self.pool),
        })
    }

    pub fn decoded_block_count(&self) -> usize {
        self.tokens.decoded_block_count()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CorpusReadError {
    #[error("the corpus artifact could not be decoded")]
    Corruption(#[source] CorpusError),
}

#[derive(Clone)]
pub struct CorpusReader {
    identity: CorpusIdentity,
    tokens: Arc<PreparedTokenReader>,
    pool: Arc<ThreadPool>,
}

#[derive(Clone)]
pub struct BoundCorpusReader {
    tokens: Arc<PreparedTokenReader>,
    pool: Arc<ThreadPool>,
}

impl CorpusReader {
    pub fn identity(&self) -> &CorpusIdentity {
        &self.identity
    }

    pub fn bind(&self, identity: &CorpusIdentity) -> Option<BoundCorpusReader> {
        (identity == &self.identity).then(|| BoundCorpusReader {
            tokens: Arc::clone(&self.tokens),
            pool: Arc::clone(&self.pool),
        })
    }

    pub fn decoded_block_count(&self) -> usize {
        self.tokens.decoded_block_count()
    }
}

impl BoundCorpusReader {
    pub fn sentence_attributes_bounded(
        &self,
        index: u64,
        limit: usize,
    ) -> Result<Option<lingrep_core::token_match::BoundTokenSentence>, CorpusReadError> {
        self.tokens
            .sentence_attributes_bounded(index, limit)
            .map_err(CorpusReadError::Corruption)
    }

    pub fn sentence_projection_bounded(
        &self,
        index: u64,
        attributes: &[lingrep_core::token_match::AttributeKey],
        limit: usize,
    ) -> Result<Option<lingrep_core::token_match::BoundTokenSentence>, CorpusReadError> {
        self.tokens
            .sentence_projection_bounded(index, attributes, limit)
            .map_err(CorpusReadError::Corruption)
    }

    pub fn sentence_words_bounded(
        &self,
        index: u64,
        limit: usize,
    ) -> Result<Option<Vec<String>>, CorpusReadError> {
        self.tokens
            .sentence_words_bounded(index, limit)
            .map_err(CorpusReadError::Corruption)
    }
    pub async fn sentence(&self, index: u64) -> Result<Option<TokenInfoSentence>, CorpusReadError> {
        self.decode_sentences(&[index])
            .map(|mut values| values.pop().flatten())
    }

    pub(crate) fn decode_display_sentences(
        &self,
        indices: &[u64],
    ) -> Result<Vec<lingrep_core::token_match::BoundTokenSentence>, CorpusReadError> {
        self.tokens
            .decode_display_sentences(&self.pool, indices)
            .map_err(CorpusReadError::Corruption)
    }

    pub fn decode_sentences(
        &self,
        indices: &[u64],
    ) -> Result<Vec<Option<TokenInfoSentence>>, CorpusReadError> {
        self.tokens
            .decode_sentences(&self.pool, indices)
            .map_err(CorpusReadError::Corruption)
    }

    pub fn decode_sentences_with_attributes(
        &self,
        indices: &[u64],
        attributes: &[TokenAttributeIndex],
    ) -> Result<Vec<Option<TokenInfoSentence>>, CorpusReadError> {
        self.tokens
            .decode_sentences_with_attributes(&self.pool, indices, attributes)
            .map_err(CorpusReadError::Corruption)
    }

    pub fn decoded_block_count(&self) -> usize {
        self.tokens.decoded_block_count()
    }
}

struct RuntimeInner {
    corpus_path: PathBuf,
    context: Arc<ServerContext>,
    input_format: Option<lingrep_core::corpus::CorpusFormat>,
    markdown: MarkdownReaderConfig,
    max_record_bytes: usize,
    lifecycle: Mutex<CacheLifecycle>,
    readiness_tx: watch::Sender<CacheReadiness>,
    /// Shared with every [`ReadyCorpus`] this runtime hands out, so one open
    /// serves every request against the same artifact.
    provenance: Arc<ProvenanceCache>,
    /// Shared per-artifact document metadata summary cache (bounded by MAX_FIELDS).
    metadata_summary: MetadataSummaryMemo,
    inventory:
        crate::corpus_context::Memo<Arc<CorpusArtifact>, Arc<crate::conllu_fields::Inventory>>,
    annotation_keys: crate::corpus_context::Memo<Arc<CorpusArtifact>, Vec<String>>,
}

impl RuntimeInner {
    fn new(
        corpus_path: PathBuf,
        context: Arc<ServerContext>,
        input_format: Option<lingrep_core::corpus::CorpusFormat>,
        markdown: MarkdownReaderConfig,
        max_record_bytes: usize,
        lifecycle: CacheLifecycle,
    ) -> Self {
        let (readiness_tx, _) = watch::channel(lifecycle.readiness());
        Self {
            corpus_path,
            context,
            input_format,
            markdown,
            max_record_bytes,
            lifecycle: Mutex::new(lifecycle),
            readiness_tx,
            provenance: Arc::new(ProvenanceCache::default()),
            metadata_summary: MetadataSummaryMemo::default(),
            inventory: Arc::default(),
            annotation_keys: Arc::default(),
        }
    }

    fn transition(&self, lifecycle: &mut CacheLifecycle, next: CacheLifecycle) {
        *lifecycle = next;
        self.readiness_tx.send_replace(lifecycle.readiness());
    }
}

#[derive(Clone)]
pub struct CorpusRuntime {
    inner: Arc<RuntimeInner>,
}

impl std::fmt::Debug for CorpusRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CorpusRuntime")
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct CorpusRuntimeInvalidator {
    inner: Arc<RuntimeInner>,
}

impl CorpusRuntime {
    pub async fn open(
        path: impl AsRef<Path>,
        context: Arc<ServerContext>,
    ) -> Result<Self, CorpusError> {
        let artifact_path = path.as_ref().to_path_buf();
        let artifact = Arc::new(CorpusArtifact::open(&artifact_path)?);
        let _provenance = artifact.provenance_view().await?;
        let tokens = Arc::new(artifact.token_reader()?);
        let identity =
            CorpusIdentity::new(format_identity(artifact.analysis_identity().as_bytes()));
        Ok(Self {
            inner: Arc::new(RuntimeInner::new(
                PathBuf::new(),
                context,
                None,
                default_markdown(),
                DEFAULT_MAX_INPUT_RECORD_BYTES,
                CacheLifecycle::Ready {
                    identity,
                    artifact,
                    on_corruption: OnCorruption::Keep,
                    tokens,
                },
            )),
        })
    }

    pub fn from_ready(
        identity: CorpusIdentity,
        artifact: CorpusArtifact,
        context: Arc<ServerContext>,
    ) -> Self {
        let tokens = Arc::new(
            artifact
                .token_reader()
                .expect("from_ready requires a valid V1 token reader"),
        );
        Self {
            inner: Arc::new(RuntimeInner::new(
                PathBuf::new(),
                context,
                None,
                default_markdown(),
                DEFAULT_MAX_INPUT_RECORD_BYTES,
                CacheLifecycle::Ready {
                    identity,
                    artifact: Arc::new(artifact),
                    on_corruption: OnCorruption::Keep,
                    tokens,
                },
            )),
        }
    }

    pub fn new(context: Arc<ServerContext>, corpus_path: impl Into<PathBuf>) -> io::Result<Self> {
        Self::with_reader(
            context,
            corpus_path,
            None,
            default_markdown(),
            DEFAULT_MAX_INPUT_RECORD_BYTES,
        )
    }

    pub fn new_with_override(
        context: Arc<ServerContext>,
        corpus_path: impl Into<PathBuf>,
        input_format: Option<lingrep_core::corpus::CorpusFormat>,
        markdown: MarkdownReaderConfig,
        max_record_bytes: usize,
    ) -> io::Result<Self> {
        Self::with_reader(
            context,
            corpus_path,
            input_format,
            markdown,
            max_record_bytes,
        )
    }

    fn with_reader(
        context: Arc<ServerContext>,
        corpus_path: impl Into<PathBuf>,
        input_format: Option<lingrep_core::corpus::CorpusFormat>,
        markdown: MarkdownReaderConfig,
        max_record_bytes: usize,
    ) -> io::Result<Self> {
        Ok(Self {
            inner: Arc::new(RuntimeInner::new(
                corpus_path.into(),
                context,
                input_format,
                markdown,
                max_record_bytes,
                CacheLifecycle::Idle,
            )),
        })
    }

    pub fn readiness(&self) -> watch::Receiver<CacheReadiness> {
        self.inner.readiness_tx.subscribe()
    }

    /// The process-wide shared resources this runtime was built with. Cloning
    /// shares the same `ServerContext`; it is never rebuilt.
    #[must_use]
    pub fn context(&self) -> Arc<ServerContext> {
        Arc::clone(&self.inner.context)
    }

    pub fn invalidator(&self) -> CorpusRuntimeInvalidator {
        CorpusRuntimeInvalidator {
            inner: Arc::clone(&self.inner),
        }
    }

    pub async fn ready(&self) -> Option<ReadyCorpus> {
        match &*self.inner.lifecycle.lock().await {
            CacheLifecycle::Ready {
                identity,
                artifact,
                on_corruption: _,
                tokens,
            } => Some(ReadyCorpus {
                identity: identity.clone(),
                artifact: Arc::clone(artifact),
                pool: self.inner.context.pool(),
                tokens: Arc::clone(tokens),
                provenance: Arc::clone(&self.inner.provenance),
                metadata_summary: Arc::clone(&self.inner.metadata_summary),
                inventory: Arc::clone(&self.inner.inventory),
                annotation_keys: Arc::clone(&self.inner.annotation_keys),
            }),
            _ => None,
        }
    }

    pub async fn start_or_observe(&self) {
        let mut lifecycle = self.inner.lifecycle.lock().await;
        if !matches!(*lifecycle, CacheLifecycle::Idle) {
            return;
        }
        self.inner.transition(
            &mut lifecycle,
            CacheLifecycle::Building {
                rebuild: false,
                lines_processed: 0,
            },
        );
        drop(lifecycle);
        self.spawn_builder();
    }

    fn spawn_builder(&self) {
        let inner = Arc::clone(&self.inner);
        let worker_inner = Arc::clone(&inner);
        let handle = tokio::runtime::Handle::current();
        let worker = tokio::task::spawn_blocking(move || prepare_artifact(&worker_inner, &handle));
        tokio::spawn(async move {
            let result = worker.await.unwrap_or(Err(CacheFailureCategory::Task));
            let mut lifecycle = inner.lifecycle.lock().await;
            match result {
                Ok((identity, artifact, provenance, source_backed)) => {
                    let tokens = if let Ok(reader) = artifact.token_reader() {
                        Arc::new(reader)
                    } else {
                        inner.transition(
                            &mut lifecycle,
                            CacheLifecycle::Failed {
                                category: CacheFailureCategory::Corruption,
                            },
                        );
                        return;
                    };
                    let artifact = Arc::new(artifact);
                    inner
                        .provenance
                        .seed(Arc::clone(&artifact), Arc::new(provenance))
                        .await;
                    let rebuild =
                        matches!(*lifecycle, CacheLifecycle::Building { rebuild: true, .. });
                    inner.transition(
                        &mut lifecycle,
                        CacheLifecycle::Ready {
                            identity,
                            artifact,
                            on_corruption: match (source_backed, rebuild) {
                                (false, _) => OnCorruption::Keep,
                                (true, true) => OnCorruption::Discard,
                                (true, false) => OnCorruption::Rebuild,
                            },
                            tokens,
                        },
                    );
                }
                Err(category) => {
                    inner.transition(&mut lifecycle, CacheLifecycle::Failed { category });
                }
            }
        });
    }
}

impl CorpusRuntimeInvalidator {
    /// Reports corruption only if `read` still holds the ready artifact;
    /// stale or repeated reports return `false` without changes.
    /// Artifacts beside declared sources are deleted and rebuilt once;
    /// further corruption deletes the replacement and fails the runtime until restart.
    /// Declared artifacts remain on disk, with the runtime failed until restart.
    /// Dropping the future leaves the state unchanged or the transition complete.
    pub async fn invalidate_corrupt(&self, read: &ReadyCorpus) -> bool {
        let (discard, rebuild) = {
            let mut lifecycle = self.inner.lifecycle.lock().await;
            let CacheLifecycle::Ready {
                artifact,
                on_corruption,
                ..
            } = &*lifecycle
            else {
                return false;
            };
            if !Arc::ptr_eq(artifact, &read.artifact) {
                return false;
            }
            let (discard, rebuild) = match on_corruption {
                OnCorruption::Keep => (None, false),
                OnCorruption::Rebuild => (Some(Arc::clone(artifact)), true),
                OnCorruption::Discard => (Some(Arc::clone(artifact)), false),
            };
            tracing::error!(rebuild, "corpus artifact reported corrupt");
            let next = if rebuild {
                CacheLifecycle::Building {
                    rebuild: true,
                    lines_processed: 0,
                }
            } else {
                CacheLifecycle::Failed {
                    category: CacheFailureCategory::Corruption,
                }
            };
            self.inner.transition(&mut lifecycle, next);
            (discard, rebuild)
        };
        if discard.is_some() || rebuild {
            // Cleanup continues if the caller drops its future after the lifecycle transition.
            let inner = Arc::clone(&self.inner);
            let cleanup = tokio::spawn(async move {
                if let Some(artifact) = discard {
                    let removed =
                        tokio::task::spawn_blocking(move || artifact.discard_corrupt_cache()).await;
                    if !matches!(removed, Ok(Ok(()))) {
                        tracing::error!(?removed, "could not safely discard the corrupt cache");
                        let mut lifecycle = inner.lifecycle.lock().await;
                        inner.transition(
                            &mut lifecycle,
                            CacheLifecycle::Failed {
                                category: CacheFailureCategory::Corruption,
                            },
                        );
                        return;
                    }
                }
                if rebuild {
                    CorpusRuntime { inner }.spawn_builder();
                }
            });
            let _ = cleanup.await;
        }
        true
    }
}

struct HashingReader<R> {
    reader: R,
    observation: SourceObservation,
    ended: bool,
}

impl<R: Read> HashingReader<R> {
    fn new(
        reader: R,
        observation: SourceObservation,
        logical_name: &str,
    ) -> Result<Self, IdentityError> {
        observation.begin_source(logical_name)?;
        Ok(Self {
            reader,
            observation,
            ended: false,
        })
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return self.reader.read(buffer);
        }
        let read = self.reader.read(buffer)?;
        if read == 0 {
            if !self.ended {
                self.observation.end_source().map_err(io::Error::other)?;
                self.ended = true;
            }
        } else {
            self.observation
                .update_source_bytes(&buffer[..read])
                .map_err(io::Error::other)?;
        }
        Ok(read)
    }
}

#[derive(Clone, Default)]
struct DiscoveredDocuments(Arc<StdMutex<VecDeque<SourceDocument>>>);

impl DiscoveredDocuments {
    fn drain(&self) -> Result<Vec<SourceDocument>, CacheFailureCategory> {
        let mut documents = self.0.lock().map_err(classify(
            CacheFailureCategory::Task,
            "lock discovered document queue",
        ))?;
        Ok(documents.drain(..).collect())
    }
}

struct ArtifactCorpusEvents {
    discovery: Option<CorpusDiscovery>,
    current: Option<Box<dyn Iterator<Item = io::Result<CorpusEvent>> + Send>>,
    config: CorpusReadConfig,
    observation: SourceObservation,
    max_record_bytes: usize,
    documents: DiscoveredDocuments,
    report: Arc<StdMutex<Option<DiscoveryReport>>>,
}

impl ArtifactCorpusEvents {
    fn new(
        root: &Path,
        config: CorpusReadConfig,
        observation: SourceObservation,
        max_record_bytes: usize,
    ) -> Result<
        (
            AdmittedCorpus<Self>,
            DiscoveredDocuments,
            Arc<StdMutex<Option<DiscoveryReport>>>,
        ),
        CacheFailureCategory,
    > {
        let discovery =
            CorpusDiscovery::new(root, lingrep_core::corpus::TraversalLimits::default()).map_err(
                classify(
                    CacheFailureCategory::Configuration,
                    "open recursive source discovery",
                ),
            )?;
        let documents = DiscoveredDocuments::default();
        let report = Arc::new(StdMutex::new(None));
        let events = Self {
            discovery: Some(discovery),
            current: None,
            config,
            observation,
            max_record_bytes,
            documents: documents.clone(),
            report: Arc::clone(&report),
        };
        Ok((AdmittedCorpus::new(events), documents, report))
    }

    fn open_document(
        &self,
        document: &SourceDocument,
    ) -> io::Result<Box<dyn Iterator<Item = io::Result<CorpusEvent>> + Send>> {
        let file = File::open(&document.path)?;
        let reader = HashingReader::new(file, self.observation.clone(), &document.logical_name)
            .map_err(io::Error::other)?;
        let (reader, _) = BoundedRecordReader::new(
            BufReader::new(reader),
            self.max_record_bytes,
            document.logical_name.clone(),
        );
        let format = match &self.config {
            CorpusReadConfig::Plain => InputFormat::Plaintext,
            CorpusReadConfig::Jsonl => InputFormat::Jsonl,
            CorpusReadConfig::JsonlReading => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "reading-constrained JSONL is supported by ling tokenize",
                ));
            }
            // Rejected at declaration validation. Raw CoNLL-U must not pass
            // through this worker's configured analyzer; lingrep-web accepts the
            // prepared artifact produced by ling instead.
            CorpusReadConfig::Conllu => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a raw conllu corpus must be prepared with ling before lingrep-web serves it",
                ));
            }
            CorpusReadConfig::Markdown(config) => InputFormat::Markdown(config.clone()),
            // Rejected at declaration validation (see `State` validation); this
            // arm keeps the mapping total for any construction path.
            CorpusReadConfig::Bccwj => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a bccwj corpus is not supported by lingrep-web; ling reads BCCWJ distributions",
                ));
            }
            CorpusReadConfig::Tei | CorpusReadConfig::SoranohaTei => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a TEI corpus must be prepared with ling corpus build before lingrep-web serves it",
                ));
            }
            CorpusReadConfig::Soranoha => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "a soranoha archive must be prepared with ling corpus build before lingrep-web serves it",
                ));
            }
        };
        Ok(stream_input_events(
            format,
            reader,
            document.logical_name.clone(),
            None,
        ))
    }
}

impl Iterator for ArtifactCorpusEvents {
    type Item = io::Result<CorpusEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.current.as_mut().and_then(Iterator::next) {
                return Some(event);
            }
            self.current = None;
            let discovery = self.discovery.as_mut()?;
            match discovery.next_document() {
                Ok(Some(document)) => match self.open_document(&document) {
                    Ok(events) => {
                        let mut pending = match self.documents.0.lock() {
                            Ok(pending) => pending,
                            Err(_) => {
                                return Some(Err(io::Error::other(
                                    "discovered document queue lock poisoned",
                                )));
                            }
                        };
                        pending.push_back(document);
                        drop(pending);
                        self.current = Some(events);
                    }
                    Err(error) => return Some(Err(error)),
                },
                Ok(None) => {
                    let discovery = self
                        .discovery
                        .take()
                        .expect("open discovery was just borrowed");
                    return match discovery.finish() {
                        Ok(report) => match self.report.lock() {
                            Ok(mut stored) => {
                                *stored = Some(report);
                                None
                            }
                            Err(_) => Some(Err(io::Error::other("discovery report lock poisoned"))),
                        },
                        Err(error) => Some(Err(io::Error::other(error))),
                    };
                }
                Err(error) => return Some(Err(io::Error::other(error))),
            }
        }
    }
}

fn finish_discovery(
    documents: &DiscoveredDocuments,
    report: &Arc<StdMutex<Option<DiscoveryReport>>>,
) -> Result<DiscoveryReport, CacheFailureCategory> {
    if !documents.drain()?.is_empty() {
        return Err(CacheFailureCategory::Corruption);
    }
    report
        .lock()
        .map_err(classify(
            CacheFailureCategory::Task,
            "lock discovery report",
        ))?
        .clone()
        .ok_or(CacheFailureCategory::Corruption)
}

fn finish_source_stream(
    observation: &SourceObservation,
    documents: &DiscoveredDocuments,
    report: &Arc<StdMutex<Option<DiscoveryReport>>>,
) -> Result<(ObservedSources, DiscoveryReport), CacheFailureCategory> {
    let report = finish_discovery(documents, report)?;
    let observed = observation.finish().map_err(classify(
        CacheFailureCategory::Corpus,
        "finish source observation",
    ))?;
    if observed.document_count() != report.inventory.documents {
        return Err(CacheFailureCategory::Corruption);
    }
    Ok((observed, report))
}

/// Bring this runtime's corpus to a ready artifact.
///
/// Only a source-backed artifact may be discarded on corruption.
fn prepare_artifact(
    inner: &RuntimeInner,
    handle: &tokio::runtime::Handle,
) -> Result<(CorpusIdentity, CorpusArtifact, ProvenanceView, bool), CacheFailureCategory> {
    if lingrep_corpus::is_prepared_artifact(&inner.corpus_path) {
        return adopt_declared_artifact(inner, handle);
    }
    let read_config = read_config(
        &inner.corpus_path,
        inner.input_format,
        inner.markdown.clone(),
    );
    let observed = scan_source(
        &inner.corpus_path,
        read_config.clone(),
        inner.max_record_bytes,
    )?;
    let fingerprint = inner.context.dictionary_fingerprint().map_err(classify(
        CacheFailureCategory::Dictionary,
        "load dictionary",
    ))?;
    // The descriptor is derived from the fingerprint rather than from a
    // loaded plan: naming a content-addressed artifact has to happen *before*
    // the ~1.31 GB dictionary load below, and the analyzer's semantics are a
    // pure function of the settings `build_artifact` will configure the plan
    // with.
    let descriptor = VibratoPlan::descriptor_for(
        fingerprint,
        ExtractionProfile::Morphology,
        SegmentationMode::Input,
        BUILD_NORMALIZATION,
    );
    let analysis = AnalysisInputs::new(
        build_reader_identity(&read_config),
        AdmissionIdentity::current(),
        &descriptor,
    );
    let analysis_identity = derive_analysis_identity(&observed, &analysis);
    let identity = CorpusIdentity::new(format_identity(analysis_identity.as_bytes()));
    let destination = canonical_artifact_path(
        &inner.corpus_path,
        &analysis_identity,
        TrustClass::LocallyExecuted,
    );

    if destination.exists() {
        let artifact = open_published(&destination, &analysis_identity)?;
        let provenance = handle
            .block_on(artifact.provenance_view())
            .map_err(classify(
                CacheFailureCategory::Corruption,
                "open V1 provenance view",
            ))?;
        report_retained_artifacts(inner, &destination);
        return Ok((identity, artifact, provenance, true));
    }
    // The permit bounds concurrent builds, not dictionary memory: every build
    // analyzes with `ServerContext::plan`, whose one tokenizer memory-maps a
    // globally-cached decompressed copy.
    let permit = handle
        .block_on(inner.context.build_permit().acquire_owned())
        .expect("the build semaphore is never closed");
    let artifact = build_artifact(
        inner,
        &destination,
        read_config,
        analysis,
        analysis_identity,
        fingerprint,
    );
    drop(permit);
    let artifact = artifact?;
    let provenance = handle
        .block_on(artifact.provenance_view())
        .map_err(classify(
            CacheFailureCategory::Corruption,
            "open V1 provenance view",
        ))?;
    report_retained_artifacts(inner, &destination);
    Ok((identity, artifact, provenance, true))
}

fn report_retained_artifacts(inner: &RuntimeInner, current: &Path) {
    if !tracing::event_enabled!(tracing::Level::INFO) {
        return;
    }
    let source = &inner.corpus_path;
    let Some(source_name) = source.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let report = match SiblingScan::scan(containing_directory(current)) {
        Ok(report) => report,
        Err(error) => {
            tracing::debug!(?source, %error, "Could not inspect adjacent prepared artifacts");
            return;
        }
    };
    let same_source = |path: &Path| {
        path.file_name() != current.file_name()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(parse_artifact_name)
                .is_some_and(|name| {
                    name.source_name == source_name && name.trust == TrustClass::LocallyExecuted
                })
    };
    let mut retained = report
        .realizations
        .iter()
        .filter(|sibling| sibling.is_canonically_named() && same_source(&sibling.path))
        .map(|sibling| &sibling.path)
        .chain(
            report
                .diagnostics
                .iter()
                .filter(|(path, error)| same_source(path) && is_older_format(error))
                .map(|(path, _)| path),
        )
        .collect::<Vec<_>>();
    if retained.is_empty() {
        return;
    }
    retained.sort_unstable();
    for path in retained {
        let apparent_bytes = foreign_entries(path)
            .ok()
            .filter(Vec::is_empty)
            .and_then(|_| artifact_bytes(path).ok());
        let absolute = std::path::absolute(path).ok();
        let path = absolute.as_deref().unwrap_or(path);
        tracing::info!(?path, apparent_bytes, "Retained prepared corpus artifact");
    }
    let inputs = (
        shell_path(source),
        shell_path(current),
        inner.context.dict_path().and_then(shell_path),
    );
    if let (Some(source), Some(current), Some(dictionary)) = inputs {
        use clap::ValueEnum;
        let format = inner
            .input_format
            .and_then(|format| format.to_possible_value());
        let mut reader_option = format.map_or_else(String::new, |value| {
            format!(" --input-format={}", value.get_name())
        });
        if let CorpusReadConfig::Markdown(markdown) = read_config(
            &inner.corpus_path,
            inner.input_format,
            inner.markdown.clone(),
        ) {
            for flag in lingrep_cli_common::MarkdownReaderArgs::flags_for(&markdown) {
                reader_option.push(' ');
                reader_option.push_str(&lingrep_cli_common::quote_posix(&flag));
            }
        }
        tracing::info!(
            command = %format_args!(
                "ling corpus prune --source={source} --keep={current} --dict-path={dictionary}{reader_option} --include-all-superseded"
            ),
            "Preview cleanup of retained prepared corpus artifacts"
        );
    } else {
        tracing::info!(
            ?source,
            ?current,
            dictionary = ?inner.context.dict_path(),
            input_format = ?inner.input_format,
            "Preview cleanup with ling corpus prune --source SOURCE --keep CURRENT --dict-path DICTIONARY --include-all-superseded"
        );
    }
}

fn shell_path(path: &Path) -> Option<String> {
    let absolute = std::path::absolute(path).ok()?;
    let text = absolute
        .to_str()
        .filter(|text| !text.chars().any(char::is_control))?;
    Some(lingrep_cli_common::quote_posix(text))
}

fn open_published(
    destination: &Path,
    analysis_identity: &AnalysisIdentity,
) -> Result<CorpusArtifact, CacheFailureCategory> {
    let artifact = CorpusArtifact::open_expected_analysis(destination, analysis_identity).map_err(
        classify(
            CacheFailureCategory::Corruption,
            "open content-addressed V1 artifact",
        ),
    )?;
    if artifact.trust_class() != TrustClass::LocallyExecuted {
        tracing::warn!("content-addressed cache records a different trust class");
        return Err(CacheFailureCategory::Corruption);
    }
    Ok(artifact)
}

/// Adopt an artifact the operator named directly, instead of building one.
///
/// A prepared artifact is **producer-free**: nothing here reads, or needs, the
/// source it was built from. That is what lets lingrep-web serve a corpus format it
/// cannot itself read — a BCCWJ distribution prepared by
/// `ling corpus build --input-format bccwj` is an ordinary artifact by the
/// time it gets here — and it is why no reader configuration is consulted on
/// this path.
///
/// `CorpusArtifact::open` is the admission check: manifest, component presence
/// and component lengths. It hashes nothing, so a declared artifact starts
/// serving without a scan; complete verification remains
/// `ling corpus inspect --verify`.
fn adopt_declared_artifact(
    inner: &RuntimeInner,
    handle: &tokio::runtime::Handle,
) -> Result<(CorpusIdentity, CorpusArtifact, ProvenanceView, bool), CacheFailureCategory> {
    let artifact = CorpusArtifact::open(&inner.corpus_path).map_err(classify(
        CacheFailureCategory::Corruption,
        "open declared V1 artifact",
    ))?;
    let provenance = handle
        .block_on(artifact.provenance_view())
        .map_err(classify(
            CacheFailureCategory::Corruption,
            "open V1 provenance view",
        ))?;
    let identity = CorpusIdentity::new(format_identity(artifact.analysis_identity().as_bytes()));
    Ok((identity, artifact, provenance, false))
}

fn read_web_build_window(
    events: &mut AdmittedCorpus<ArtifactCorpusEvents>,
    documents: &DiscoveredDocuments,
    window: &mut Vec<BuildEntry>,
    held: &mut Option<(BuildEntry, usize)>,
) -> Result<bool, CacheFailureCategory> {
    read_build_window(
        window,
        held,
        BUILD_WINDOW_EVENTS,
        BUILD_WINDOW_BYTES,
        || {
            let event = events
                .next()
                .transpose()
                .map_err(classify(CacheFailureCategory::Corpus, "read corpus event"))?;
            Ok((documents.drain()?, event))
        },
        |error| classify(CacheFailureCategory::Corpus, "measure corpus event")(error),
    )
}

fn build_artifact(
    inner: &RuntimeInner,
    destination: &Path,
    read_config: CorpusReadConfig,
    analysis: AnalysisInputs,
    expected_analysis: AnalysisIdentity,
    fingerprint: [u8; 32],
) -> Result<CorpusArtifact, CacheFailureCategory> {
    let plan = inner
        .context
        .plan()
        .map_err(|unavailable| {
            classify(CacheFailureCategory::Dictionary, "create tokenizer")(format!(
                "{unavailable:?}"
            ))
        })?
        .reconfigured(
            fingerprint,
            ExtractionProfile::Morphology,
            SegmentationMode::Input,
            BUILD_NORMALIZATION,
        );
    let analyzer_record = lingrep_corpus::AnalyzerRecord::from_descriptor(plan.descriptor());
    let schema = plan.schema().clone();
    let projection = schema
        .bind_projection(schema.keys().iter().cloned())
        .map_err(classify(
            CacheFailureCategory::Cache,
            "bind V1 analyzer schema",
        ))?;
    // Analysis lanes over the one shared scan pool, not a pool of their own:
    // thread count stays a property of the process, not of how many corpora
    // are declared, and this build already holds the single build permit.
    let pool = inner.context.pool();
    let mut session = AnalyzerLanes::new(&plan, pool.current_num_threads(), &pool);
    if inner.context.builds_stopping() {
        return Err(stopped("begin V1 artifact"));
    }
    let mut builder = CorpusBuilder::begin_with_schema(
        BuildConfig {
            analysis,
            analyzer: analyzer_record,
            dictionary: DictionaryFingerprint::from_bytes(fingerprint),
            trust: TrustClass::LocallyExecuted,
            temp_budget: Arc::new(TempBudget::new(ARTIFACT_TEMP_BUDGET)),
            sentence_metadata_keys: read_config
                .format()
                .sentence_metadata_keys()
                .iter()
                .map(|key| (*key).to_owned())
                .collect(),
        },
        destination,
        schema,
    )
    .map_err(classify(CacheFailureCategory::Cache, "begin V1 artifact"))?;
    let observation = builder.source_observation();
    let (mut events, documents, report) = ArtifactCorpusEvents::new(
        &inner.corpus_path,
        read_config,
        observation.clone(),
        inner.max_record_bytes,
    )?;
    let mut active_physical = None;
    let mut unit_index = 0_u64;
    // A bounded read window, analyzed as one batch and replayed in read order.
    // The reader's interleaving is buffered along with its events, so a
    // drained source still registers exactly where it did before; only the
    // tokenizing half moved off this thread.
    let mut window = Vec::new();
    let mut held = None;
    let mut reached_end = false;
    while !reached_end {
        reached_end = read_web_build_window(&mut events, &documents, &mut window, &mut held)?;

        let inputs = window
            .iter()
            .filter_map(|(_, event)| event.as_ref().and_then(AdmittedCorpusEvent::sentence))
            .map(|sentence| {
                TextUnit::sentence(
                    InputUnitId::new(sentence.id.get()),
                    sentence.text.clone(),
                    BUILD_NORMALIZATION,
                )
                .map_err(|_| CacheFailureCategory::Corruption)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut analyzed = if inputs.is_empty() {
            Vec::new()
        } else {
            session
                .analyze_bounded_batch(inputs, &projection)
                .map_err(|_| CacheFailureCategory::Corruption)?
                .into_inputs()
                .into_vec()
        }
        .into_iter();

        replay_build_window(
            &mut builder,
            &mut window,
            &mut active_physical,
            |error| classify(CacheFailureCategory::Cache, "register V1 source")(error),
            || {
                if inner.context.builds_stopping() {
                    return Err(stopped("push V1 corpus event"));
                }
                Ok(())
            },
            |builder, event| {
                let sentence = if event.sentence().is_some() {
                    Some(analyzed.next().ok_or(CacheFailureCategory::Corruption)?)
                } else {
                    None
                };
                let pending = builder.push_corpus_event(&event).map_err(classify(
                    CacheFailureCategory::Cache,
                    "push V1 corpus event",
                ))?;
                if let (Some(pending), Some(analyzed)) = (pending, sentence) {
                    pending
                        .push_analyzed_sentence(analyzed, &projection)
                        .map_err(classify(
                            CacheFailureCategory::Cache,
                            "push V1 tokenized sentence",
                        ))?;
                }
                if unit_index.is_multiple_of(1_024) {
                    let mut lifecycle = inner.lifecycle.blocking_lock();
                    if let CacheLifecycle::Building { rebuild, .. } = *lifecycle {
                        inner.transition(
                            &mut lifecycle,
                            CacheLifecycle::Building {
                                rebuild,
                                lines_processed: unit_index + 1,
                            },
                        );
                    }
                }
                unit_index += 1;
                Ok(())
            },
        )?;
    }
    let report = finish_discovery(&documents, &report)?;
    let running = || !inner.context.builds_stopping();
    let finished =
        builder.finish_guarded_with_expected(report, Some(expected_analysis), running, running);
    let artifact = match finished {
        Ok(Some(artifact)) => artifact,
        Ok(None) => return Err(stopped("publish immutable V1 artifact")),
        Err(CorpusError::DestinationExists { .. }) => {
            open_published(destination, &expected_analysis)?
        }
        Err(error) => {
            return Err(classify(
                CacheFailureCategory::Cache,
                "publish immutable V1 artifact",
            )(error));
        }
    };
    Ok(artifact)
}

fn scan_source(
    root: &Path,
    config: CorpusReadConfig,
    max_record_bytes: usize,
) -> Result<ObservedSources, CacheFailureCategory> {
    let observation = SourceObservation::new();
    let (events, documents, report) =
        ArtifactCorpusEvents::new(root, config, observation.clone(), max_record_bytes)?;
    for event in events {
        event.map_err(classify(
            CacheFailureCategory::Corpus,
            "preflight corpus event",
        ))?;
        documents.drain()?;
    }
    let (observed, _) = finish_source_stream(&observation, &documents, &report)?;
    Ok(observed)
}

#[cfg(test)]
pub(crate) fn test_ready_corpus(
    sentences: Vec<Vec<lingrep_core::token_match::TokenInfo>>,
) -> (tempfile::TempDir, ReadyCorpus) {
    use lingrep_core::corpus::{
        AdmittedSentence, DiscoveryReport, DocumentId, InventoryStats, SourceDocument,
        TraversalHighWater, TraversalLimits,
    };

    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("unit.lingcorpus");
    let mut builder = CorpusBuilder::begin(
        BuildConfig {
            analysis: AnalysisInputs::new(
                ReaderIdentity::from_bytes([1; 32]),
                AdmissionIdentity::from_bytes([2; 32]),
                &lingrep_corpus::vibrato_fixture_descriptor(),
            ),
            analyzer: lingrep_corpus::AnalyzerRecord::vibrato_fixture(),
            dictionary: DictionaryFingerprint::from_bytes([3; 32]),
            trust: TrustClass::LocallyExecuted,
            temp_budget: Arc::new(TempBudget::new(16 * 1024 * 1024)),
            sentence_metadata_keys: Vec::new(),
        },
        &destination,
    )
    .unwrap();
    let source = SourceDocument {
        ordinal: 0,
        logical_name: "unit.md".into(),
        path: PathBuf::from("/unused/unit.md"),
        target_group_ordinal: 0,
        external_target: false,
    };
    builder.register_source_document(&source).unwrap();
    let observation = builder.source_observation();
    observation.begin_source("unit.md").unwrap();
    observation.update_source_bytes(b"unit").unwrap();
    observation.end_source().unwrap();
    builder
        .push_corpus_event(&AdmittedCorpusEvent::DocumentStart {
            id: DocumentId::new(0),
            source_name: "unit.md".into(),
            metadata: Box::new([]),
        })
        .unwrap();
    builder
        .push_corpus_event(&AdmittedCorpusEvent::DivisionStart(std::sync::Arc::new(
            lingrep_core::corpus::Division {
                source_id: None,
                id: lingrep_core::corpus::DivisionId(0),
                document_id: DocumentId::new(0),
                kind: "paragraph".into(),
                parent_id: None,
                metadata: Box::new([]),
            },
        )))
        .unwrap();
    for (ordinal, tokens) in sentences.iter().enumerate() {
        let pending = builder
            .push_corpus_event(&AdmittedCorpusEvent::Sentence(AdmittedSentence {
                annotations: Box::new([]),
                structure: Default::default(),
                id: lingrep_core::corpus::SentenceId::new(ordinal as u64),
                document_id: DocumentId::new(0),
                document_sentence_ordinal: ordinal as u64,
                text: String::new(),
                words: None,
                document_relations: None,
                enhanced_graph: None,
                active_labels: Box::new([]),
                metadata: Box::new([]),
            }))
            .unwrap()
            .unwrap();
        pending.push_tokenized_sentence(tokens).unwrap();
    }
    builder
        .push_corpus_event(&AdmittedCorpusEvent::DivisionEnd {
            id: lingrep_core::corpus::DivisionId(0),
        })
        .unwrap();
    builder
        .push_corpus_event(&AdmittedCorpusEvent::DocumentEnd {
            id: DocumentId::new(0),
        })
        .unwrap();
    let mut digest = blake3::Hasher::new();
    digest.update(&7_u64.to_le_bytes());
    digest.update(b"unit.md");
    let artifact = builder
        .finish(DiscoveryReport {
            inventory: InventoryStats {
                documents: 1,
                distinct_targets: 1,
                alias_documents: 0,
                max_target_multiplicity: 1,
                external_targets: 0,
            },
            configured_limits: TraversalLimits::default(),
            observed: TraversalHighWater::default(),
            ordered_inventory_digest: *digest.finalize().as_bytes(),
        })
        .unwrap();
    let ready = ReadyCorpus::from_artifact(
        CorpusIdentity::new("fixture"),
        artifact,
        Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        ),
    )
    .unwrap();
    (directory, ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_windows_bound_heading_only_markdown() {
        for (heading, count) in [
            ("# Heading\n".to_owned(), BUILD_WINDOW_EVENTS),
            (format!("# {}\n", "字".repeat(1_024)), 100),
        ] {
            let directory = tempfile::tempdir().unwrap();
            std::fs::write(directory.path().join("sections.md"), heading.repeat(count)).unwrap();
            let (mut events, documents, _) = ArtifactCorpusEvents::new(
                directory.path(),
                CorpusReadConfig::Markdown(default_markdown()),
                SourceObservation::new(),
                DEFAULT_MAX_INPUT_RECORD_BYTES,
            )
            .unwrap();
            let mut window = Vec::new();
            let mut held = None;
            assert!(
                !read_web_build_window(&mut events, &documents, &mut window, &mut held).unwrap()
            );
            assert!(window.len() <= BUILD_WINDOW_EVENTS);
            if count < BUILD_WINDOW_EVENTS {
                assert!(window.len() < count);
            }

            let mut headings = 0;
            let mut reached_end = false;
            loop {
                headings += window
                    .iter()
                    .filter(|(_, event)| {
                        matches!(event, Some(AdmittedCorpusEvent::DivisionStart(_)))
                    })
                    .count();
                if reached_end {
                    break;
                }
                reached_end =
                    read_web_build_window(&mut events, &documents, &mut window, &mut held).unwrap();
            }
            assert_eq!(headings, count);
        }
    }

    /// `lingrep-web` and `ling corpus build` must address one JSONL root once.
    ///
    /// The literal is `ling`'s, pinned again on this side so the two are
    /// contested by a value rather than by an argument. `lingrep-web` used to derive
    /// `ea7b9486…` here — the unframed reader digest, because the framed
    /// derivation was private to `ling`'s command module — so one source
    /// produced two artifacts whose decoded sentences were byte-identical.
    ///
    /// A plaintext root is asserted alongside, since the documented contract
    /// covers both, and Markdown is asserted to *differ*: `lingrep-web` reads that
    /// dialect with conversion-artifact recovery and the CLI does not, which is
    /// part of `reader_tag`, so two names for one `.md` tree is correct.
    #[test]
    fn a_jsonl_or_plaintext_root_is_addressed_exactly_as_lingrep_addresses_it() {
        let hex = |identity: &ReaderIdentity| {
            identity
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };

        assert_eq!(
            hex(&build_reader_identity(&CorpusReadConfig::Jsonl)),
            "47b4314deac532ceabd3ab570d24b9ad82301a6e483ea43d5f2de7688f5064d7"
        );
        assert_eq!(
            hex(&build_reader_identity(&CorpusReadConfig::Plain)),
            "a1d310bf887c4b50cfc4814f0f95c4b304a9e69eb476c66456a49c3fc11ddda1"
        );

        let markdown = CorpusReadConfig::Markdown(
            MarkdownReaderConfig::new(SectionPolicy::default()).recover_conversion_artifacts(),
        );
        assert_ne!(
            hex(&build_reader_identity(&markdown)),
            "6de13997319c4350999d2aa5c8aa944f463eb34d148eeeae28eafdcafd8d1754",
            "the Markdown dialects differ by design and must keep two names"
        );
    }

    /// The reader identity and the analyzer descriptor read one policy.
    ///
    /// They are two independent identity inputs written from the same constant,
    /// and nothing else forces them to agree.
    #[test]
    fn one_normalization_reaches_both_identity_inputs() {
        assert_eq!(
            build_reader_identity(&CorpusReadConfig::Jsonl),
            ReaderIdentity::derive(&CorpusReadConfig::Jsonl, BUILD_NORMALIZATION)
        );
        assert_eq!(
            VibratoPlan::descriptor_for(
                [0; 32],
                ExtractionProfile::Morphology,
                SegmentationMode::Input,
                BUILD_NORMALIZATION,
            )
            .normalization(),
            BUILD_NORMALIZATION
        );
    }

    #[tokio::test]
    async fn a_corruption_report_dropped_while_provenance_is_being_opened_still_rebuilds() {
        let directory = tempfile::tempdir().unwrap();
        let corpus = directory.path().join("corpus.jsonl");
        std::fs::write(&corpus, "{\"sentences\":[\"猫。\"]}\n").unwrap();
        let dictionary = lingrep_core::testing::MiniDictionary::new();
        let context = Arc::new(ServerContext::new(dictionary.path()).unwrap());
        let runtime = CorpusRuntime::new(context, &corpus).unwrap();
        runtime.start_or_observe().await;
        let mut readiness = runtime.readiness();
        readiness
            .wait_for(|readiness| matches!(readiness, CacheReadiness::Ready { .. }))
            .await
            .unwrap();
        let corrupt = runtime.ready().await.unwrap();

        let opening = runtime.inner.provenance.view.lock().await;
        let invalidator = runtime.invalidator();
        {
            let report = std::pin::pin!(invalidator.invalidate_corrupt(&corrupt));
            let _ = futures::poll!(report);
        }
        drop(opening);

        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                readiness.borrow_and_update();
                if let Some(rebuilt) = runtime.ready().await
                    && !Arc::ptr_eq(&rebuilt.artifact, &corrupt.artifact)
                {
                    return;
                }
                readiness.changed().await.unwrap();
            }
        })
        .await
        .expect("the corpus is rebuilt after the report was dropped");
    }

    #[test]
    fn ready_sentence_count_uses_the_already_open_source() {
        let (directory, ready) =
            test_ready_corpus(vec![vec![lingrep_core::token_match::TokenInfo::default()]]);
        let token_path = directory.path().join("unit.lingcorpus/tokens.v1.zst");
        let moved = directory.path().join("tokens.v1.zst.moved");
        std::fs::rename(&token_path, &moved).unwrap();

        assert_eq!(ready.sentence_count().unwrap(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cache_recovery_preserves_replacements_and_foreign_files() {
        for replace_directory in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let corpus = directory.path().join("corpus.jsonl");
            std::fs::write(&corpus, "{\"sentences\":[\"猫。\"]}\n").unwrap();
            let dictionary = lingrep_core::testing::MiniDictionary::new();
            let context = Arc::new(ServerContext::new(dictionary.path()).unwrap());
            let runtime = CorpusRuntime::new(context, &corpus).unwrap();
            runtime.start_or_observe().await;
            let mut readiness = runtime.readiness();
            readiness
                .wait_for(|state| matches!(state, CacheReadiness::Ready { .. }))
                .await
                .unwrap();
            let ready = runtime.ready().await.unwrap();
            let path = ready.artifact.directory();
            if replace_directory {
                std::fs::rename(path, directory.path().join("moved-cache")).unwrap();
                std::fs::create_dir(path).unwrap();
            }
            let foreign = path.join("notes.txt");
            std::fs::write(&foreign, "keep").unwrap();

            assert!(runtime.invalidator().invalidate_corrupt(&ready).await);
            assert_eq!(std::fs::read_to_string(foreign).unwrap(), "keep");
            assert!(matches!(
                *readiness.borrow(),
                CacheReadiness::Failed {
                    category: CacheFailureCategory::Corruption
                }
            ));
        }
    }

    #[tokio::test]
    async fn invalidate_corrupt_releases_lifecycle_before_blocking_removal() {
        let directory = tempfile::tempdir().unwrap();
        let corpus = directory.path().join("corpus.jsonl");
        std::fs::write(&corpus, "{\"sentences\":[\"猫。\"]}\n").unwrap();
        let dictionary = lingrep_core::testing::MiniDictionary::new();
        let context = Arc::new(ServerContext::new(dictionary.path()).unwrap());
        let runtime = CorpusRuntime::new(context, &corpus).unwrap();
        runtime.start_or_observe().await;
        let mut readiness = runtime.readiness();
        readiness
            .wait_for(|state| matches!(state, CacheReadiness::Ready { .. }))
            .await
            .unwrap();
        let corrupt = runtime.ready().await.unwrap();
        let invalidator = runtime.invalidator();

        let mut report = std::pin::pin!(invalidator.invalidate_corrupt(&corrupt));
        assert!(
            futures::poll!(report.as_mut()).is_pending(),
            "directory removal must offload to spawn_blocking rather than completing synchronously under the lifecycle lock"
        );
        assert!(
            runtime.inner.lifecycle.try_lock().is_ok(),
            "lifecycle lock must be released before blocking removal runs"
        );
        assert!(matches!(
            *runtime.readiness().borrow(),
            CacheReadiness::Building { .. }
        ));
        assert!(report.await);

        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                readiness.borrow_and_update();
                if let Some(rebuilt) = runtime.ready().await
                    && !Arc::ptr_eq(&rebuilt.artifact, &corrupt.artifact)
                {
                    return;
                }
                readiness.changed().await.unwrap();
            }
        })
        .await
        .expect("rebuilt corpus should become ready after offloaded deletion");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn startup_seeds_provenance_cache_for_first_ready_caller() {
        use lingrep_core::token_match::TokenInfo;

        let (directory, _) = test_ready_corpus(vec![vec![TokenInfo::default().with_orth("猫")]]);
        let artifact_path = directory.path().join("unit.lingcorpus");
        let context = Arc::new(ServerContext::new("/unused/dict").unwrap());
        let runtime = CorpusRuntime::new(context, &artifact_path).unwrap();
        runtime.start_or_observe().await;
        let mut readiness = runtime.readiness();
        readiness
            .wait_for(|state| matches!(state, CacheReadiness::Ready { .. }))
            .await
            .unwrap();
        let ready = runtime.ready().await.unwrap();
        let seeded = {
            let guard = runtime.inner.provenance.view.lock().await;
            guard
                .as_ref()
                .map(|(art, view)| (Arc::clone(art), Arc::clone(view)))
        };
        let (seeded_artifact, seeded_view) = seeded.expect("startup must seed ProvenanceCache");
        assert!(Arc::ptr_eq(&seeded_artifact, &ready.artifact));
        let first_view = ready.provenance().await.unwrap();
        assert!(
            Arc::ptr_eq(&first_view, &seeded_view),
            "first ready.provenance() must reuse the startup-validated view without reopening"
        );
    }
}

#[cfg(test)]
mod cause_logging_tests {
    use super::{CacheFailureCategory, classify};

    #[test]
    fn classify_preserves_the_coarse_category() {
        let error = std::io::Error::other("disk gone");
        let category = classify(CacheFailureCategory::Cache, "open corpus component")(error);
        assert_eq!(category, CacheFailureCategory::Cache);
    }
}
