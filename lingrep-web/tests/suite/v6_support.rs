#![allow(clippy::unwrap_used)]
use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use lingrep_core::{
    corpus::{
        AdmittedCorpusEvent, AdmittedSentence, DiscoveryReport, DocumentId, InventoryStats,
        SourceDocument, TraversalHighWater, TraversalLimits,
    },
    spill::TempBudget,
    token_match::TokenInfo,
};
use lingrep_corpus::{
    AdmissionIdentity, AnalysisInputs, BuildConfig, CorpusArtifact, CorpusBuilder,
    DictionaryFingerprint, PreparedSentenceSource, ReaderIdentity,
};
use lingrep_web::corpus_runtime::{CorpusIdentity, CorpusRuntime, ReadyCorpus};
use lingrep_web::corpus_set::{CorpusName, CorpusSlot};

pub struct ArtifactFixture {
    pub directory: tempfile::TempDir,
    pub path: PathBuf,
}

pub fn corrupt_first_token_block(path: &Path) {
    let bytes = std::fs::read(path).unwrap();
    let schema_len = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as u64;
    let mut file = OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start(128 + schema_len)).unwrap();
    file.write_all(&[0xff]).unwrap();
}

pub fn build_artifact(documents: Vec<(&str, u64, bool, Vec<Vec<TokenInfo>>)>) -> ArtifactFixture {
    build_artifact_with_sections(documents, Vec::new())
}

pub fn build_artifact_with_sections(
    documents: Vec<(&str, u64, bool, Vec<Vec<TokenInfo>>)>,
    sections: Vec<Vec<String>>,
) -> ArtifactFixture {
    build_artifact_with_metadata(documents, sections, Vec::new())
}

pub fn build_artifact_with_metadata(
    documents: Vec<(&str, u64, bool, Vec<Vec<TokenInfo>>)>,
    sections: Vec<Vec<String>>,
    metadata: Vec<lingrep_core::corpus::Metadata>,
) -> ArtifactFixture {
    build_artifact_with_spans(documents, sections, metadata, Vec::new())
}

/// `spans` holds each sentence's span layer, indexed by corpus sentence ordinal.
pub fn build_artifact_with_spans(
    documents: Vec<(&str, u64, bool, Vec<Vec<TokenInfo>>)>,
    sections: Vec<Vec<String>>,
    metadata: Vec<lingrep_core::corpus::Metadata>,
    spans: Vec<Vec<lingrep_core::token_match::SentenceSpan>>,
) -> ArtifactFixture {
    build_artifact_analyzed_by(
        &lingrep_corpus::vibrato_fixture_descriptor(),
        documents,
        sections,
        metadata,
        spans,
        None,
    )
}

pub fn dependency_fixture(text: &str) -> (ArtifactFixture, Arc<CorpusRuntime>) {
    use lingrep_core::corpus::conllu;
    let sentence = conllu::Reader::new(text.as_bytes(), "fixture.conllu")
        .next()
        .unwrap()
        .unwrap();
    let fixture = build_artifact_analyzed_by(
        &conllu::analyzer_descriptor(),
        vec![("fixture.conllu", 0, false, vec![vec![]])],
        vec![],
        vec![],
        vec![],
        Some(sentence),
    );
    runtime(ready("dependency", fixture))
}

fn build_artifact_analyzed_by(
    descriptor: &lingrep_core::analysis::AnalyzerDescriptor,
    documents: Vec<(&str, u64, bool, Vec<Vec<TokenInfo>>)>,
    sections: Vec<Vec<String>>,
    metadata: Vec<lingrep_core::corpus::Metadata>,
    spans: Vec<Vec<lingrep_core::token_match::SentenceSpan>>,
    parsed: Option<lingrep_core::corpus::conllu::Sentence>,
) -> ArtifactFixture {
    let documents = documents
        .into_iter()
        .map(|(name, group, external, sentences)| (name.to_owned(), group, external, sentences))
        .collect::<Vec<_>>();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fixture.lingcorpus");
    let sources = documents
        .iter()
        .enumerate()
        .map(
            |(ordinal, (logical_name, target_group_ordinal, external_target, _))| SourceDocument {
                ordinal: ordinal as u64,
                logical_name: logical_name.clone(),
                path: PathBuf::from(format!("/unused/{logical_name}")),
                target_group_ordinal: *target_group_ordinal,
                external_target: *external_target,
            },
        )
        .collect::<Vec<_>>();
    let config = BuildConfig {
        analysis: AnalysisInputs::new(
            ReaderIdentity::from_bytes([1; 32]),
            AdmissionIdentity::from_bytes([2; 32]),
            descriptor,
        ),
        analyzer: lingrep_corpus::AnalyzerRecord::from_descriptor(descriptor),
        dictionary: DictionaryFingerprint::from_bytes([3; 32]),
        trust: lingrep_corpus::TrustClass::LocallyExecuted,
        temp_budget: Arc::new(TempBudget::new(16 * 1024 * 1024)),
        sentence_metadata_keys: Vec::new(),
    };
    let mut builder = if parsed.is_some() {
        CorpusBuilder::begin_with_schema(
            config,
            &path,
            lingrep_core::corpus::conllu::token_schema(),
        )
    } else {
        CorpusBuilder::begin(config, &path)
    }
    .unwrap();
    let observation = builder.source_observation();
    let mut sentence_ordinal = 0_u64;
    for (source, (_, _, _, sentences)) in sources.iter().zip(&documents) {
        builder.register_source_document(source).unwrap();
        observation.begin_source(&source.logical_name).unwrap();
        observation
            .update_source_bytes(source.logical_name.as_bytes())
            .unwrap();
        observation.end_source().unwrap();
        builder
            .push_corpus_event(&AdmittedCorpusEvent::DocumentStart {
                id: DocumentId::new(source.ordinal),
                source_name: source.logical_name.clone(),
                metadata: metadata
                    .get(source.ordinal as usize)
                    .cloned()
                    .unwrap_or_default(),
            })
            .unwrap();
        builder
            .push_corpus_event(&AdmittedCorpusEvent::DivisionStart(std::sync::Arc::new(
                lingrep_core::corpus::Division {
                    source_id: None,
                    id: lingrep_core::corpus::DivisionId(source.ordinal),
                    document_id: DocumentId::new(source.ordinal),
                    kind: "paragraph".into(),
                    parent_id: None,
                    metadata: Box::new([]),
                },
            )))
            .unwrap();
        for (local_ordinal, tokens) in sentences.iter().enumerate() {
            let pending = builder
                .push_corpus_event(&AdmittedCorpusEvent::Sentence(AdmittedSentence {
                    annotations: Box::new([]),
                    structure: Default::default(),
                    id: lingrep_core::corpus::SentenceId::new(sentence_ordinal),
                    document_id: DocumentId::new(source.ordinal),
                    document_sentence_ordinal: local_ordinal as u64,
                    text: String::new(),
                    words: None,
                    document_relations: None,
                    enhanced_graph: parsed.as_ref().map(|s| s.enhanced_graph().clone()),
                    active_labels: sections
                        .get(sentence_ordinal as usize)
                        .cloned()
                        .unwrap_or_default()
                        .into_boxed_slice(),
                    metadata: Box::new([]),
                }))
                .unwrap()
                .unwrap();
            match spans.get(sentence_ordinal as usize) {
                _ if let Some(sentence) = &parsed => {
                    let schema = lingrep_core::corpus::conllu::token_schema();
                    let projection = schema
                        .bind_projection(schema.keys().iter().cloned())
                        .unwrap();
                    pending
                        .push_bound_sentence(sentence.project(&projection).unwrap(), &projection)
                        .unwrap();
                }
                Some(spans) if !spans.is_empty() => {
                    let schema = lingrep_core::token_match::TokenSchema::unidic_morphology();
                    let projection = schema
                        .bind_projection(schema.keys().iter().cloned())
                        .unwrap();
                    let words =
                        lingrep_core::token_match::BoundTokenSentence::project(&projection, tokens)
                            .unwrap()
                            .with_spans(spans.clone())
                            .unwrap();
                    pending.push_bound_sentence(words, &projection).unwrap();
                }
                _ => pending.push_tokenized_sentence(tokens).unwrap(),
            }
            sentence_ordinal += 1;
        }
        builder
            .push_corpus_event(&AdmittedCorpusEvent::DivisionEnd {
                id: lingrep_core::corpus::DivisionId(source.ordinal),
            })
            .unwrap();
        builder
            .push_corpus_event(&AdmittedCorpusEvent::DocumentEnd {
                id: DocumentId::new(source.ordinal),
            })
            .unwrap();
    }
    builder.finish(discovery_report(&sources)).unwrap();
    ArtifactFixture { directory, path }
}

pub fn open_artifact(fixture: &ArtifactFixture) -> CorpusArtifact {
    CorpusArtifact::open(&fixture.path).unwrap()
}

pub fn ready_fixture(
    identity: &str,
    sentences: Vec<Vec<TokenInfo>>,
) -> (ArtifactFixture, ReadyCorpus) {
    ready_fixture_with_spans(identity, sentences, Vec::new())
}

fn ready_fixture_with_spans(
    identity: &str,
    sentences: Vec<Vec<TokenInfo>>,
    spans: Vec<Vec<lingrep_core::token_match::SentenceSpan>>,
) -> (ArtifactFixture, ReadyCorpus) {
    let fixture = build_artifact_with_spans(
        vec![("fixture.md", 0, false, sentences)],
        Vec::new(),
        Vec::new(),
        spans,
    );
    ready(identity, fixture)
}

fn ready(identity: &str, fixture: ArtifactFixture) -> (ArtifactFixture, ReadyCorpus) {
    let ready = ReadyCorpus::from_artifact(
        CorpusIdentity::new(identity),
        open_artifact(&fixture),
        Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        ),
    )
    .unwrap();
    (fixture, ready)
}

pub fn runtime_fixture(
    identity: &str,
    sentences: Vec<Vec<TokenInfo>>,
) -> (ArtifactFixture, Arc<CorpusRuntime>) {
    runtime_fixture_with_spans(identity, sentences, Vec::new())
}

pub fn runtime_fixture_with_spans(
    identity: &str,
    sentences: Vec<Vec<TokenInfo>>,
    spans: Vec<Vec<lingrep_core::token_match::SentenceSpan>>,
) -> (ArtifactFixture, Arc<CorpusRuntime>) {
    runtime(ready_fixture_with_spans(identity, sentences, spans))
}

/// A runtime over a corpus whose analysis records `language` and otherwise matches
/// [`runtime_fixture`]'s.
pub fn runtime_fixture_in_language(
    identity: &str,
    language: &str,
    sentences: Vec<Vec<TokenInfo>>,
) -> (ArtifactFixture, Arc<CorpusRuntime>) {
    let base = lingrep_corpus::vibrato_fixture_descriptor();
    let descriptor = lingrep_core::analysis::AnalyzerDescriptor::new(
        base.family(),
        base.profile(),
        base.segmentation(),
        base.normalization(),
        language,
        base.boundary_policy(),
        *base.implementation_digest(),
        *base.resource_manifest_digest(),
        *base.projection_policy_digest(),
        *base.alignment_policy_digest(),
        *base.component_closure_digest(),
        *base.output_config_digest(),
        base.schema_digest(),
    )
    .unwrap();
    let fixture = build_artifact_analyzed_by(
        &descriptor,
        vec![("fixture.md", 0, false, sentences)],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
    );
    runtime(ready(identity, fixture))
}

fn runtime(
    (fixture, ready): (ArtifactFixture, ReadyCorpus),
) -> (ArtifactFixture, Arc<CorpusRuntime>) {
    let context = Arc::new(lingrep_web::server_context::ServerContext::new("/tmp/dict").unwrap());
    let runtime = Arc::new(CorpusRuntime::from_ready(
        ready.identity,
        Arc::into_inner(ready.artifact).expect("fixture has one artifact owner"),
        context,
    ));
    (fixture, runtime)
}

/// Wrap a test runtime as the default-keyed corpus slot a `CoordinatorRegistry`
/// admission needs. Most test fixtures care about only one corpus, so this
/// gives them a slot without threading a whole `CorpusSet` through.
pub fn default_slot(runtime: Arc<CorpusRuntime>) -> CorpusSlot {
    CorpusSlot::new(CorpusName::default_key(), runtime, "test-corpus".into())
}

pub(crate) fn discovery_report(documents: &[SourceDocument]) -> DiscoveryReport {
    let mut groups = HashMap::<u64, u64>::new();
    let mut external_targets = 0_u64;
    let mut digest = blake3::Hasher::new();
    for document in documents {
        *groups.entry(document.target_group_ordinal).or_default() += 1;
        external_targets += u64::from(document.external_target);
        digest.update(&(document.logical_name.len() as u64).to_le_bytes());
        digest.update(document.logical_name.as_bytes());
    }
    let document_count = documents.len() as u64;
    let distinct_targets = groups.len() as u64;
    DiscoveryReport {
        inventory: InventoryStats {
            documents: document_count,
            distinct_targets,
            alias_documents: document_count - distinct_targets,
            max_target_multiplicity: groups.values().copied().max().unwrap_or(0),
            external_targets,
        },
        configured_limits: TraversalLimits::default(),
        observed: TraversalHighWater {
            max_depth: 2,
            examined_entries: document_count,
            max_directory_entries: documents.len(),
            index_bytes: 0,
        },
        ordered_inventory_digest: *digest.finalize().as_bytes(),
    }
}

pub trait RevisionTestExt {
    fn accept_next_revision(
        &self,
        workbench: lingrep_web::revision::WorkbenchId,
        slot: &lingrep_web::corpus_set::CorpusSlot,
        source: String,
    ) -> impl std::future::Future<Output = lingrep_web::revision::RevisionId> + Send;
}

impl RevisionTestExt for lingrep_web::coordinator::CoordinatorRegistry {
    async fn accept_next_revision(
        &self,
        workbench: lingrep_web::revision::WorkbenchId,
        slot: &lingrep_web::corpus_set::CorpusSlot,
        source: String,
    ) -> lingrep_web::revision::RevisionId {
        self.accept_revision(
            workbench,
            slot,
            lingrep_web::coordinator::RevisionRequest {
                source: source.into(),
                ..Default::default()
            },
        )
        .await
        .expect("test revision admission")
    }
}

/// A Markdown source tree, the prepared artifact lingrep-web builds from it,
/// and the reading sidecar `ling corpus render` writes for that artifact.
pub struct MarkdownFixture {
    pub directory: tempfile::TempDir,
    pub _dictionary: lingrep_core::testing::MiniDictionary,
    pub artifact: PathBuf,
    pub sidecar: PathBuf,
}

pub async fn prepare_source(
    root: &Path,
    dictionary: &lingrep_core::testing::MiniDictionary,
) -> (ReadyCorpus, lingrep_core::corpus::MarkdownReaderConfig) {
    use clap::Parser;
    let args = lingrep_web::Args::try_parse_from([
        "lingrep-web".as_ref(),
        "--dict-path".as_ref(),
        dictionary.path().as_os_str(),
        "--input".as_ref(),
        root.as_os_str(),
    ])
    .unwrap();
    let config = lingrep_web::serve::config(&args).unwrap();
    let markdown = config.markdown.clone().recover_conversion_artifacts();
    let store = lingrep_web::serve::store(&args, config).await.unwrap();
    let runtime = Arc::clone(&store.corpora.resolve(None).unwrap().runtime);
    let ready = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        loop {
            if let Some(ready) = runtime.ready().await {
                return ready;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    (ready, markdown)
}

/// Builds a [`MarkdownFixture`] from `documents`, `(file name, Markdown)`
/// pairs in file-name order.
pub async fn markdown_fixture(documents: &[(&str, &str)]) -> MarkdownFixture {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("papers");
    std::fs::create_dir(&root).unwrap();
    for (name, text) in documents {
        std::fs::write(root.join(name), text).unwrap();
    }
    let dictionary = lingrep_core::testing::MiniDictionary::new();
    let (ready, markdown) = prepare_source(&root, &dictionary).await;
    let artifact = lingrep_corpus::canonical_artifact_path(
        &root,
        ready.artifact.analysis_identity(),
        lingrep_corpus::TrustClass::LocallyExecuted,
    );
    let observation = lingrep_corpus::SourceObservation::new();
    for (name, text) in documents {
        observation.begin_source(name).unwrap();
        observation.update_source_bytes(text.as_bytes()).unwrap();
        observation.end_source().unwrap();
    }
    let sidecar = directory.path().join("papers.reading");
    lingrep_corpus::ReadingSidecarWriter::new(&ready.artifact, markdown, &sidecar)
        .unwrap()
        .write(
            &observation.finish().unwrap(),
            |name| std::fs::read(root.join(name)),
            &lingrep_core::execution::CancellationFlag::new(),
        )
        .await
        .unwrap()
        .publish()
        .unwrap();
    MarkdownFixture {
        directory,
        _dictionary: dictionary,
        artifact,
        sidecar,
    }
}

pub fn full_sentence_source(artifact: &CorpusArtifact) -> PreparedSentenceSource {
    let schema = artifact.token_schema().unwrap();
    let projection = schema
        .bind_projection(schema.keys().iter().cloned())
        .unwrap();
    artifact.bound_sentence_source(&projection).unwrap()
}

pub fn runtime_config(max_kwic: usize) -> lingrep_web::state::Config {
    lingrep_web::state::Config {
        dict_path: None,
        corpora: Vec::new(),
        input_format: None,
        markdown: lingrep_core::corpus::MarkdownReaderConfig::new(
            lingrep_core::corpus::SectionPolicy::default(),
        ),
        max_record_bytes: lingrep_core::execution::DEFAULT_MAX_INPUT_RECORD_BYTES,
        detail_limits: lingrep_web::state::DetailLimits { max_kwic },
    }
}
