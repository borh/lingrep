//! Binds count tables to served corpora and catalogs, then answers document-metadata queries from those tables.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lingrep_core::corpus::{Metadata, MetadataScalar, MetadataValue, metadata_from_json};
use lingrep_core::scope::{DocumentOutcome, ScopeClause, Verdict, document_selector};
use lingrep_corpus::{
    CountTable, CountTableError, CountTableKey, DocumentMask, FieldValue, Group, KeyEquals, TopRow,
    VerifiedCountTable,
};
use serde::{Deserialize, Serialize};

mod documents;
mod entry;
mod keyness;

pub use keyness::{ContrastAnswer, ContrastQuery, Scope, ScopeUnsupported};

use lingrep_core::execution::CancellationFlag;
use lingrep_core::spill::{SortedRunCounts, SpillPolicy, TempBudget};

const SPILL_POLICY: SpillPolicy = SpillPolicy {
    max_pending_bytes: 8 * 1024 * 1024,
    max_pending_keys: 100_000,
    merge_fan_in: 16,
};
const MAX_TEMP_BYTES: u64 = 64 * 1024 * 1024 * 1024;

use crate::catalog_index::CatalogIndex;
use crate::corpus_runtime::{CacheReadiness, CorpusRuntime};
use crate::corpus_set::{CorpusName, CorpusSet};
use crate::ling_invocation::LingInvocation;
use crate::metadata_labels::KeyLabels;

/// Rows a query returns when it names no limit.
pub const PAGE_ROWS: usize = 100;
const MAX_PAGE_ROWS: usize = 1_000;
const MAX_QUERY_ITEMS: usize = 100_000;
const MAX_MASK_BYTES: usize = 32 * 1024 * 1024;
const MAX_PROJECTED_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub struct FrequencyViews {
    pairs: Vec<FrequencyPair>,
    dimensions: HashMap<CorpusName, Arc<[Dimension]>>,
    metadata_keys: BTreeSet<String>,
    labels: KeyLabels,
    recent: Mutex<VecDeque<Arc<Self>>>,
    temporary: Option<(tempfile::TempDir, lingrep_core::spill::TempReservation)>,
    metadata_bytes: u64,
}

/// Queries cap masks at 32 MiB and source strings in returned projections at
/// 32 MiB; individual groups contain at most 100,000 names and values.
/// Ranking and facet aggregation spill to temporary files.
pub struct FrequencyPair {
    pub corpus: CorpusName,
    pub corpus_display: String,
    pub catalog: String,
    /// The catalog source whose fingerprint the table records.
    pub source: String,
    pub(crate) table: VerifiedCountTable,
    command_inputs: Option<[String; 3]>,
    /// Whether the catalog has `near` tests, which the server's word vectors resolve.
    binds_vectors: bool,
    documents: Arc<documents::Documents>,
    table_documents: documents::TableDocuments,
    patterns: Vec<PatternSource>,
    default_pattern: Option<String>,
    workbench: Option<String>,
    matcher: Option<entry::EntryMatcher>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PatternSource {
    pub name: String,
    pub source: Option<String>,
    /// The field names of the pattern's compound keys, which exact key
    /// predicates can name.
    pub key_fields: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Dimension {
    pub key: String,
    /// Documents that carry the key.
    pub documents: u64,
    #[serde(flatten)]
    pub kind: DimensionKind,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DimensionKind {
    /// Text values compared with `in` and `not in`, or for list values with
    /// `contains` and `not contains`.
    Categorical { list: bool, values: usize },
    /// Numbers compared with `>=` and `<=`.
    Range { min: f64, max: f64 },
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "m", rename_all = "snake_case")]
pub enum Condition {
    In {
        #[serde(default)]
        v: Vec<String>,
    },
    Out {
        #[serde(default)]
        v: Vec<String>,
    },
    Range {
        #[serde(default)]
        lo: Option<serde_json::Number>,
        #[serde(default)]
        hi: Option<serde_json::Number>,
    },
}

/// Reasons a frequency query cannot return rows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Unsupported {
    Syntax {
        message: String,
    },
    /// The clause names `@section`; a count table holds counts per document.
    Section,
    /// The clause references sentence metadata or divisions.
    Sentence,
    /// A condition names a key this corpus does not offer.
    UnknownKey {
        key: String,
    },
    /// A value cannot be written in a clause.
    Unwritable {
        key: String,
        value: String,
    },
    /// A condition does not fit its key's kind.
    Shape {
        key: String,
    },
    /// The pattern has no entry with the given group.
    UnknownEntry,
    /// An exact key predicate names a field the pattern's keys lack, or one
    /// holding a list.
    KeyField {
        message: String,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    Count,
    Works,
    Key,
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub pattern: String,
    pub conditions: BTreeMap<String, Condition>,
    /// A clause written as text, used instead of `conditions`.
    pub clause: Option<String>,
    pub sort: Sort,
    pub filter: String,
    /// Key fields that must equal the given values exactly.
    pub key: BTreeMap<String, String>,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub kept: u64,
    pub of: u64,
    /// Documents admitted by the other conditions but excluded here for a missing field.
    pub excluded_missing_field_documents: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub rank: u64,
    pub group: serde_json::Value,
    pub text: String,
    pub count: u64,
    pub works: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Answer {
    pub clause: String,
    pub command: String,
    pub recompute_command: String,
    pub occurrences: u64,
    /// Admitted documents in which the pattern occurs.
    pub works: u64,
    pub documents_admitted: u64,
    pub tokens_admitted: u64,
    /// Entries with a nonzero count, or under exact key predicates those
    /// they admit, and those the text filter keeps.
    pub entries: u64,
    pub matching: u64,
    /// For each condition that writes a predicate, the occurrences under
    /// every condition and under every condition except it.
    pub kept: BTreeMap<String, Kept>,
    /// Under exact key predicates, the entries they admit, summed before
    /// the text filter, paging and limits.
    pub subset: Option<Subset>,
    pub rows: Vec<Row>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Subset {
    pub occurrences: u64,
    /// Admitted documents with at least one occurrence of the subset.
    pub works: u64,
    pub entries: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    #[error("unknown pattern {0:?}")]
    UnknownPattern(String),
    #[error(
        "frequency query exceeds the {resource} limit of {limit}; use `ling table` for larger queries"
    )]
    ResourceLimit { resource: &'static str, limit: u64 },
    #[error(transparent)]
    Table(#[from] CountTableError),
    #[error(transparent)]
    Metadata(#[from] std::io::Error),
    /// An entry's lines that could not be matched, or that disagree with
    /// the table's counts.
    #[error("{0}")]
    Lines(String),
}

impl QueryError {
    /// Returns true for unknown patterns and exceeded query limits, whose
    /// messages can be returned to the client without exposing server paths.
    #[must_use]
    pub fn is_request_error(&self) -> bool {
        match self {
            Self::UnknownPattern(_)
            | Self::ResourceLimit { .. }
            | Self::Table(CountTableError::GroupLimit(_)) => true,
            Self::Metadata(error) | Self::Table(CountTableError::Io(error)) => {
                exceeds_temp_budget(error)
            }
            Self::Table(_) | Self::Lines(_) => false,
        }
    }
}

fn exceeds_temp_budget(error: &std::io::Error) -> bool {
    matches!(
        error.get_ref(),
        Some(inner) if inner.is::<lingrep_core::spill::TempCapacityError>()
    )
}

#[derive(Default)]
struct ProjectionBudget {
    bytes: usize,
    values: usize,
}

impl ProjectionBudget {
    fn charge(&mut self, text: &str) -> Result<(), QueryError> {
        self.bytes = self
            .bytes
            .checked_add(text.len())
            .filter(|bytes| *bytes <= MAX_PROJECTED_BYTES)
            .ok_or(QueryError::ResourceLimit {
                resource: "projected bytes",
                limit: MAX_PROJECTED_BYTES as u64,
            })?;
        if self.values == MAX_QUERY_ITEMS {
            return Err(QueryError::ResourceLimit {
                resource: "projected values",
                limit: MAX_QUERY_ITEMS as u64,
            });
        }
        self.values += 1;
        Ok(())
    }

    fn group(&mut self, group: &Group<'_>) -> Result<(), QueryError> {
        match group {
            Group::Surface(text) | Group::Unit(text) | Group::Term(text) => self.charge(text),
            Group::Key(fields) => {
                for (name, value) in fields {
                    self.charge(name)?;
                    match value {
                        FieldValue::Scalar(text) => self.charge(text)?,
                        FieldValue::List(values) => {
                            for text in values {
                                self.charge(text)?;
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ValueQuery {
    pub filter: String,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Serialize)]
pub struct ValuePage {
    pub values: Vec<(String, u64)>,
    pub selected: Vec<(String, u64)>,
    pub matching: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum ViewOrder {
    Count,
    Works(u64),
    Key(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct ViewRow {
    order: ViewOrder,
    rank: u64,
    entry: u32,
    count: u64,
    works: u64,
}

pub enum Outcome {
    Answer(Answer),
    Unsupported(Unsupported),
}

impl FrequencyViews {
    // An opaque catalog key grants access to one custom source. Never list
    // those sources alongside publicly configured catalogs.
    pub(crate) fn for_catalog(self: &Arc<Self>, catalog: &str) -> Arc<Self> {
        self.lookup(|pair| pair.catalog == catalog)
            .unwrap_or_else(|| Arc::clone(self))
    }

    pub(crate) fn custom_catalog(&self, corpus: &CorpusName, source: &str) -> Option<String> {
        self.lookup(|pair| &pair.corpus == corpus && pair.source == source)
            .map(|views| views.pairs[0].catalog.clone())
    }

    fn recent(&self) -> MutexGuard<'_, VecDeque<Arc<Self>>> {
        self.recent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lookup(&self, matches: impl Fn(&FrequencyPair) -> bool) -> Option<Arc<Self>> {
        let mut recent = self.recent();
        let index = recent.iter().position(|views| matches(&views.pairs[0]))?;
        let found = recent.remove(index)?;
        recent.push_front(Arc::clone(&found));
        Some(found)
    }

    pub(crate) fn evict_idle_table(&self) -> bool {
        let mut recent = self.recent();
        let Some(index) = recent
            .iter()
            .rposition(|views| Arc::strong_count(views) == 1)
        else {
            return false;
        };
        let victim = recent.remove(index);
        drop(recent);
        drop(victim);
        true
    }

    pub(crate) fn metadata_bytes(&self) -> u64 {
        self.metadata_bytes
    }

    pub(crate) fn remember(
        &self,
        mut views: Self,
        directory: tempfile::TempDir,
        storage: lingrep_core::spill::TempReservation,
    ) {
        views.pairs[0].command_inputs = None;
        views.labels = self.labels.clone();
        views.temporary = Some((directory, storage));
        let mut recent = self.recent();
        recent.push_front(Arc::new(views));
        recent.truncate(4);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    pub fn pairs(&self) -> impl Iterator<Item = &FrequencyPair> {
        self.pairs.iter()
    }

    #[must_use]
    pub fn find(&self, corpus: &str, catalog: &str) -> Option<&FrequencyPair> {
        self.position(corpus, catalog)
            .map(|index| &self.pairs[index])
    }

    fn position(&self, corpus: &str, catalog: &str) -> Option<usize> {
        self.pairs
            .iter()
            .position(|pair| pair.corpus.as_str() == corpus && pair.catalog == catalog)
    }

    #[must_use]
    pub fn labels(&self) -> &KeyLabels {
        &self.labels
    }

    /// Installs labels and logs each key absent from every corpus with a count table.
    #[must_use]
    pub fn with_labels(self, labels: KeyLabels) -> Self {
        if !self.is_empty() {
            for (key, path) in labels.unused(&self.metadata_keys) {
                tracing::warn!(
                    "--metadata-labels {}: no corpus with a count table carries @document.{key}",
                    path.display()
                );
            }
        }
        Self { labels, ..self }
    }

    #[must_use]
    pub fn dimensions(&self, corpus: &CorpusName) -> &[Dimension] {
        self.dimensions
            .get(corpus)
            .map_or(&[], |dimensions| dimensions)
    }

    /// Binds each table to the served corpus and catalog identified by its
    /// analysis identity and catalog fingerprint, then opens and verifies it
    /// after the referenced corpora are ready. Metadata indexes and sorting use
    /// the system temporary directory with a shared 64 GiB limit during binding.
    ///
    /// # Errors
    ///
    /// A message naming the table for a table that cannot be read, does not
    /// verify, was written by another matcher revision, matches no served
    /// corpus or no catalog, or binds a pair another table binds; and a
    /// message naming the corpus for a corpus that fails to open.
    pub async fn bind(
        tables: &[PathBuf],
        declared: &[(CorpusName, PathBuf, String)],
        corpora: &CorpusSet,
        catalogs: &CatalogIndex,
        pattern_root: &Path,
    ) -> Result<Self, String> {
        if tables.is_empty() {
            return Ok(Self::default());
        }
        let mut identities = Vec::new();
        for (name, path, display) in declared {
            if lingrep_corpus::is_prepared_artifact(path) {
                let artifact = lingrep_corpus::CorpusArtifact::open(path)
                    .map_err(|error| format!("corpus {:?}: {error}", name.as_str()))?;
                identities.push((
                    name.clone(),
                    display.clone(),
                    path.clone(),
                    *artifact.analysis_identity(),
                ));
            }
        }
        let fingerprints = catalogs
            .keys()
            .map(|key| {
                let source = catalogs.get(key).map_or("", |source| source);
                (
                    key.to_owned(),
                    crate::patterns::web_catalog_fingerprint(source),
                )
            })
            .collect::<Vec<_>>();

        let mut bound: Vec<(PathBuf, CountTableKey, usize, String)> = Vec::new();
        for path in tables {
            let named = |message: String| format!("--count-table {}: {message}", path.display());
            let key = CountTable::read_key(path).map_err(|error| named(error.to_string()))?;
            if key.matcher_revision != lingrep_core::fsm::MATCHER_SEMANTICS_IDENTITY {
                return Err(named(format!(
                    "written by matcher revision {}, but this server counts with {}; rebuild it \
                     with `ling summarize --write-table`",
                    key.matcher_revision,
                    lingrep_core::fsm::MATCHER_SEMANTICS_IDENTITY
                )));
            }
            let corpus_matches = identities
                .iter()
                .enumerate()
                .filter(|(_, (_, _, _, identity))| *identity == key.analysis_identity)
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            if corpus_matches.is_empty() {
                return Err(named(format!(
                    "matches no served corpus: it counts analysis identity {}",
                    key.analysis_identity
                )));
            }
            let catalog_matches = fingerprints
                .iter()
                .filter(|(_, fingerprint)| *fingerprint == key.catalog_fingerprint)
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            if catalog_matches.is_empty() {
                return Err(named(format!(
                    "matches no catalog under the pattern root: it counts catalog fingerprint {}",
                    key.catalog_fingerprint
                )));
            }
            for corpus in &corpus_matches {
                for catalog in &catalog_matches {
                    if let Some((other, ..)) = bound
                        .iter()
                        .find(|(_, _, c, k)| c == corpus && k == catalog)
                    {
                        return Err(format!(
                            "--count-table {} and --count-table {} both count catalog {catalog} \
                             over corpus {:?}",
                            other.display(),
                            path.display(),
                            identities[*corpus].0.as_str()
                        ));
                    }
                    bound.push((path.clone(), key.clone(), *corpus, catalog.clone()));
                }
            }
        }

        let mut views = Self::default();
        let mut loaded: HashMap<CorpusName, Arc<CorpusDocuments>> = HashMap::new();
        for (path, key, corpus, catalog) in bound {
            tokio::task::yield_now().await;
            let (name, display, corpus_path, _) = &identities[corpus];
            let documents = if let Some(documents) = loaded.get(name) {
                Arc::clone(documents)
            } else {
                let slot = corpora
                    .resolve(Some(name.as_str()))
                    .ok_or_else(|| format!("corpus {:?} is not served", name.as_str()))?;
                let documents = Arc::new(
                    load_documents(&slot.runtime)
                        .await
                        .map_err(|error| format!("corpus {:?}: {error}", name.as_str()))?,
                );
                views
                    .dimensions
                    .insert(name.clone(), documents.dimensions.clone());
                views.metadata_keys.extend(documents.keys.iter().cloned());
                loaded.insert(name.clone(), Arc::clone(&documents));
                documents
            };
            let named = |message: String| format!("--count-table {}: {message}", path.display());
            let table = CountTable::open(&path, &key)
                .map_err(|error| named(error.to_string()))?
                .with_pool(Arc::clone(&documents.ready.pool));
            let table = table
                .into_verified()
                .map_err(|error| named(error.to_string()))?;
            let source = catalogs.get(&catalog).map_or("", |source| source);
            let vectors = {
                let compiled = crate::patterns::compile_web_pattern(source)
                    .map_err(|error| named(format!("catalog {catalog}: {error}")))?;
                table
                    .verify_coverage(&documents.ready.artifact, &compiled.matcher)
                    .map_err(|error| named(error.to_string()))?;
                crate::patterns::question_vectors_digest(
                    &compiled.matcher,
                    crate::patterns::word_vectors(),
                )
            };
            tokio::task::yield_now().await;
            let mut reader = documents
                .store
                .reader()
                .map_err(|error| named(error.to_string()))?;
            reader
                .check_ids(table.document_ids())
                .map_err(|error| named(error.to_string()))?;
            let keys = documents
                .dimensions
                .iter()
                .map(|dimension| dimension.key.clone())
                .collect::<Vec<_>>();
            let table_documents = documents::TableDocuments::build(
                &mut documents
                    .store
                    .reader()
                    .map_err(|error| named(error.to_string()))?,
                table.document_ids(),
                &keys,
                value_texts,
                &documents.budget,
            )
            .map_err(|error| named(error.to_string()))?;
            tokio::task::yield_now().await;
            let matcher = entry::EntryMatcher::new(
                &catalog,
                source,
                table.pattern_names(),
                documents.ready.clone(),
                Arc::clone(&documents.provenance),
            )
            .map_err(|message| format!("catalog {catalog}: {message}"))?;
            let mut sources = definition_sources(source);
            let patterns = table
                .pattern_names()
                .enumerate()
                .map(|(pattern, name)| {
                    Ok(PatternSource {
                        name: name.to_owned(),
                        source: sources.remove(name),
                        key_fields: table.pattern_key_fields(pattern)?,
                    })
                })
                .collect::<Result<Vec<_>, CountTableError>>()
                .map_err(|error| format!("catalog {catalog}: {error}"))?;
            let default_pattern =
                crate::patterns::default_question_definition(source).filter(|name| {
                    patterns
                        .iter()
                        .any(|pattern: &PatternSource| pattern.name == *name)
                });
            let workbench = crate::permalink::encode_query_only(source, name.as_str(), None, None)
                .and_then(|query| crate::permalink::pin_vectors(format!("{query}&d=0"), vectors))
                .ok()
                .map(|query| format!("./workbench{query}"));
            let command_inputs = command_paths([&path, corpus_path, &pattern_root.join(&catalog)]);
            views.pairs.push(FrequencyPair {
                corpus: name.clone(),
                corpus_display: display.clone(),
                catalog,
                source: source.to_owned(),
                command_inputs,
                binds_vectors: vectors.is_some(),
                table,
                documents: Arc::clone(&documents.store),
                table_documents,
                patterns,
                default_pattern,
                workbench,
                matcher: Some(matcher),
            });
        }
        views.metadata_bytes = loaded
            .values()
            .map(|documents| documents.budget.used_bytes())
            .sum();
        Ok(views)
    }
}

fn command_paths(paths: [&Path; 3]) -> Option<[String; 3]> {
    let paths = paths
        .map(std::path::absolute)
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let mut parent = paths[0].parent()?;
    while !paths.iter().all(|path| path.starts_with(parent)) {
        parent = parent.parent()?;
    }
    if parent.parent().is_none() {
        return Some([
            "TABLE.lingtable".into(),
            "CORPUS.lingcorpus".into(),
            "CATALOG.lx".into(),
        ]);
    }
    let relative = paths
        .iter()
        .map(|path| {
            let path = path.strip_prefix(parent).ok()?;
            if path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            {
                return None;
            }
            Some(format!("./{}", path.to_str()?))
        })
        .collect::<Option<Vec<_>>>()?;
    relative.try_into().ok()
}

struct CorpusDocuments {
    store: Arc<documents::Documents>,
    budget: Arc<TempBudget>,
    ready: crate::corpus_runtime::ReadyCorpus,
    provenance: Arc<lingrep_corpus::ProvenanceView>,
    keys: BTreeSet<String>,
    dimensions: Arc<[Dimension]>,
}

pub(crate) async fn ready_corpus(
    runtime: &CorpusRuntime,
) -> Result<crate::corpus_runtime::ReadyCorpus, String> {
    runtime.start_or_observe().await;
    let mut readiness = runtime.readiness();
    loop {
        match &*readiness.borrow_and_update() {
            CacheReadiness::Ready { .. } => break,
            CacheReadiness::Failed { category } => {
                return Err(format!("the corpus failed to open ({category:?})"));
            }
            CacheReadiness::Checking | CacheReadiness::Building { .. } => {}
        }
        readiness
            .changed()
            .await
            .map_err(|_| "the corpus runtime stopped".to_owned())?;
    }
    runtime
        .ready()
        .await
        .ok_or_else(|| "the corpus is no longer ready".to_owned())
}

async fn load_documents(runtime: &CorpusRuntime) -> Result<CorpusDocuments, String> {
    let ready = ready_corpus(runtime).await?;
    let view = ready
        .provenance()
        .await
        .map_err(|error| error.to_string())?;
    let budget = Arc::new(TempBudget::new(MAX_TEMP_BYTES));
    let mut writer =
        documents::Writer::new(Arc::clone(&budget)).map_err(|error| error.to_string())?;
    let mut pages = view.document_metadata_pages();
    while let Some(page) = pages.next_page().await.map_err(|error| error.to_string())? {
        for row in page {
            let metadata = match row.metadata_json.as_deref() {
                None => Metadata::default(),
                Some(raw) => serde_json::from_str::<serde_json::Value>(raw)
                    .map_err(|error| error.to_string())
                    .and_then(|value| {
                        metadata_from_json(value, "prepared document metadata")
                            .map_err(|error| error.to_string())
                    })?,
            };
            writer
                .push(
                    row.document_id.get(),
                    row.first_sentence..row.first_sentence + row.sentence_count,
                    &metadata,
                )
                .map_err(|error| error.to_string())?;
        }
    }
    let store = Arc::new(writer.finish().map_err(|error| error.to_string())?);
    tokio::task::yield_now().await;
    let mut reader = store.reader().map_err(|error| error.to_string())?;
    let mut keys = BTreeSet::new();
    let mut key_budget = ProjectionBudget::default();
    let rows = std::iter::from_fn(|| reader.next().transpose()).map(|row| {
        let metadata = row?;
        for (key, _) in &metadata {
            if !keys.contains(key) {
                key_budget.charge(key).map_err(std::io::Error::other)?;
                keys.insert(key.clone());
            }
        }
        Ok(metadata)
    });
    let dimensions = derive_dimensions(rows, Arc::clone(&budget))
        .map_err(|error| error.to_string())?
        .into();
    Ok(CorpusDocuments {
        store,
        budget,
        ready,
        provenance: view,
        keys,
        dimensions,
    })
}

fn value_texts(metadata: &Metadata, key: &str) -> Option<(bool, Vec<String>)> {
    match lookup(metadata, key) {
        Some(MetadataValue::Scalar(scalar)) => Some((false, vec![scalar_text(scalar)])),
        Some(MetadataValue::Scalars(scalars)) => {
            Some((true, scalars.iter().map(scalar_text).collect()))
        }
        _ => None,
    }
}

fn scalar_text(scalar: &MetadataScalar) -> String {
    match scalar {
        MetadataScalar::String(text) | MetadataScalar::Number(text) => text.clone(),
        MetadataScalar::Bool(value) => value.to_string(),
    }
}

fn lookup<'a>(metadata: &'a Metadata, key: &str) -> Option<&'a MetadataValue> {
    metadata
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn derive_dimensions(
    documents: impl Iterator<Item = std::io::Result<Metadata>>,
    budget: Arc<TempBudget>,
) -> std::io::Result<Vec<Dimension>> {
    struct Seen {
        summary: crate::provenance_view::MetadataFieldSummary,
        values: usize,
    }
    let mut keys: BTreeMap<String, Seen> = BTreeMap::new();
    let mut distinct = SortedRunCounts::with_policy(SPILL_POLICY, budget)?;
    for metadata in documents {
        for (key, value) in &metadata? {
            let seen = keys.entry(key.clone()).or_insert_with(|| Seen {
                summary: crate::provenance_view::MetadataFieldSummary::new(),
                values: 0,
            });
            seen.summary.observe_typed(value);
            match value {
                MetadataValue::Scalar(scalar) => {
                    distinct.add((key.clone(), scalar_text(scalar)), 1)?;
                }
                MetadataValue::Scalars(scalars) => {
                    for scalar in scalars {
                        distinct.add((key.clone(), scalar_text(scalar)), 1)?;
                    }
                }
                MetadataValue::Opaque(_) => {}
            }
        }
    }
    let mut distinct = distinct.into_sorted_drain()?;
    while let Some(((key, _), _)) = distinct.next_entry()? {
        keys.get_mut(&key).expect("observed key").values += 1;
    }
    Ok(keys
        .into_iter()
        .filter(|(key, seen)| {
            !seen.summary.other
                && document_selector(key).is_some()
                && !(seen.summary.scalars && seen.summary.lists)
        })
        .filter_map(|(key, seen)| {
            let kind = if seen.summary.numeric && seen.summary.scalars {
                DimensionKind::Range {
                    min: seen.summary.min.unwrap_or(f64::INFINITY),
                    max: seen.summary.max.unwrap_or(f64::NEG_INFINITY),
                }
            } else {
                let distinct = seen.values as u64;
                if distinct < 2 || distinct * 2 > seen.summary.present {
                    return None;
                }
                DimensionKind::Categorical {
                    list: seen.summary.lists,
                    values: seen.values,
                }
            };
            Some(Dimension {
                key,
                documents: seen.summary.present,
                kind,
            })
        })
        .collect())
}

fn quoted(key: &str, value: &str) -> Result<String, Unsupported> {
    if value.contains('"') {
        return Err(Unsupported::Unwritable {
            key: key.to_owned(),
            value: value.to_owned(),
        });
    }
    Ok(format!("\"{value}\""))
}

fn predicate(dimension: &Dimension, condition: &Condition) -> Result<Option<String>, Unsupported> {
    let key = &dimension.key;
    let selector =
        document_selector(key).ok_or_else(|| Unsupported::UnknownKey { key: key.clone() })?;
    let shape = || Unsupported::Shape { key: key.clone() };
    match (&dimension.kind, condition) {
        (DimensionKind::Categorical { list, .. }, Condition::In { v } | Condition::Out { v }) => {
            if v.is_empty() {
                return Ok(None);
            }
            let values = v
                .iter()
                .map(|value| quoted(key, value))
                .collect::<Result<Vec<_>, _>>()?;
            let out = matches!(condition, Condition::Out { .. });
            Ok(Some(match (list, out, values.as_slice()) {
                (false, false, [one]) => format!("{selector} = {one}"),
                (false, true, [one]) => format!("{selector} != {one}"),
                (false, false, _) => format!("{selector} in {{{}}}", values.join(", ")),
                (false, true, _) => format!("{selector} not in {{{}}}", values.join(", ")),
                (true, false, [one]) => format!("{selector} contains {one}"),
                (true, false, _) => format!(
                    "({})",
                    values
                        .iter()
                        .map(|value| format!("{selector} contains {value}"))
                        .collect::<Vec<_>>()
                        .join(" | ")
                ),
                (true, true, _) => values
                    .iter()
                    .map(|value| format!("{selector} not contains {value}"))
                    .collect::<Vec<_>>()
                    .join(" & "),
            }))
        }
        (DimensionKind::Range { .. }, Condition::Range { lo, hi }) => {
            let bound = |op: &str, value: &serde_json::Number| {
                let text = value.to_string();
                if text.parse::<f64>().is_ok_and(f64::is_finite) {
                    Ok(format!("{selector} {op} {text}"))
                } else {
                    Err(shape())
                }
            };
            let parts = [
                lo.as_ref().map(|lo| bound(">=", lo)),
                hi.as_ref().map(|hi| bound("<=", hi)),
            ]
            .into_iter()
            .flatten()
            .collect::<Result<Vec<_>, _>>()?;
            Ok((!parts.is_empty()).then(|| parts.join(" & ")))
        }
        _ => Err(shape()),
    }
}

struct DocumentScope<'a> {
    parsed: Option<ScopeClause>,
    written: Vec<(&'a str, String)>,
}

impl<'a> DocumentScope<'a> {
    fn resolve(
        dimensions: &'a [Dimension],
        conditions: &BTreeMap<String, Condition>,
        raw: Option<&str>,
    ) -> Result<Self, Unsupported> {
        if let Some(raw) = raw {
            return Ok(Self {
                parsed: document_clause(raw.trim())?,
                written: Vec::new(),
            });
        }
        Self::from_conditions(dimensions, conditions, None)
    }

    fn from_conditions(
        dimensions: &'a [Dimension],
        conditions: &BTreeMap<String, Condition>,
        omit: Option<&str>,
    ) -> Result<Self, Unsupported> {
        if let Some(key) = conditions
            .keys()
            .find(|key| !dimensions.iter().any(|dimension| &dimension.key == *key))
        {
            return Err(Unsupported::UnknownKey { key: key.clone() });
        }
        let mut written = Vec::new();
        for dimension in dimensions {
            let key = dimension.key.as_str();
            if Some(key) != omit
                && let Some(condition) = conditions.get(key)
                && let Some(predicate) = predicate(dimension, condition)?
            {
                written.push((key, predicate));
            }
        }
        Ok(Self {
            parsed: Self::combine(&written, None)?,
            written,
        })
    }

    fn combine(
        written: &[(&str, String)],
        omit: Option<&str>,
    ) -> Result<Option<ScopeClause>, Unsupported> {
        let source = written
            .iter()
            .filter(|(key, _)| Some(*key) != omit)
            .map(|(_, predicate)| predicate.as_str())
            .collect::<Vec<_>>()
            .join(" & ");
        document_clause(&source)
    }

    fn without(&self, key: &str) -> Result<Option<ScopeClause>, Unsupported> {
        Self::combine(&self.written, Some(key))
    }

    fn source(&self) -> &str {
        self.parsed.as_ref().map_or("", ScopeClause::source)
    }
}

fn document_clause(source: &str) -> Result<Option<ScopeClause>, Unsupported> {
    if source.trim().is_empty() {
        return Ok(None);
    }
    let clause = ScopeClause::parse(source).map_err(|error| Unsupported::Syntax {
        message: error.message,
    })?;
    if clause.names_sections() {
        return Err(Unsupported::Section);
    }
    if clause.requires_sentence_values() {
        return Err(Unsupported::Sentence);
    }
    Ok(Some(clause))
}

fn group_value(group: &Group<'_>) -> serde_json::Value {
    match group {
        Group::Surface(value) => serde_json::json!({"kind": "surface", "value": value}),
        Group::Unit(value) => serde_json::json!({"kind": "unit", "value": value}),
        Group::Term(value) => serde_json::json!({"kind": "term", "value": value}),
        Group::Key(fields) => serde_json::json!({
            "kind": "key",
            "fields": fields.iter().map(|(name, value)| match value {
                FieldValue::Scalar(value) =>
                    serde_json::json!({"kind": "scalar", "name": name, "value": value}),
                FieldValue::List(values) =>
                    serde_json::json!({"kind": "list", "name": name, "values": values}),
            }).collect::<Vec<_>>(),
        }),
    }
}

fn group_text(group: &Group<'_>) -> String {
    match group {
        Group::Surface(value) | Group::Unit(value) | Group::Term(value) => (*value).to_owned(),
        Group::Key(fields) => fields
            .iter()
            .map(|(_, value)| match value {
                FieldValue::Scalar(value) => (*value).to_owned(),
                FieldValue::List(values) => values.join(","),
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn definition_sources(source: &str) -> HashMap<String, String> {
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_lingrep::LANGUAGE.into())
        .is_err()
    {
        return HashMap::new();
    }
    let text = source.replace('\r', "\n");
    let Some(tree) = parser.parse(&text, None) else {
        return HashMap::new();
    };
    let mut found: HashMap<String, Vec<&str>> = HashMap::new();
    let mut run_start = None;
    let root = tree.root_node();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        match node.kind() {
            "comment" => {}
            "metadata_entry" | "key_entry" | "skip_entry" | "bundle_use" | "override_entry"
            | "interpret_entry" | "classify_entry" => {
                run_start.get_or_insert(node.start_byte());
            }
            "pattern_definition" => {
                let start = run_start.take().unwrap_or(node.start_byte());
                if let Some(name) = node
                    .child_by_field_name("name")
                    .and_then(|named| text.get(named.byte_range()))
                    && let Some(definition) = text.get(start..node.end_byte())
                {
                    found
                        .entry(name.to_owned())
                        .or_default()
                        .push(definition.trim_end());
                }
            }
            _ => run_start = None,
        }
    }
    found
        .into_iter()
        .map(|(name, definitions)| (name, definitions.join("\n\n")))
        .collect()
}

#[cfg(test)]
fn definition_source(source: &str, name: &str) -> Option<String> {
    definition_sources(source).remove(name)
}

fn check_cancellation(cancellation: &CancellationFlag) -> Result<(), QueryError> {
    if cancellation.is_cancelled() {
        Err(CountTableError::Cancelled.into())
    } else {
        Ok(())
    }
}

impl FrequencyPair {
    fn admit_query(&self) -> Result<(), QueryError> {
        if self.table.document_ids().len() > MAX_MASK_BYTES / 4 {
            return Err(QueryError::ResourceLimit {
                resource: "document mask bytes",
                limit: MAX_MASK_BYTES as u64,
            });
        }
        if self.patterns.len() > MAX_QUERY_ITEMS {
            return Err(QueryError::ResourceLimit {
                resource: "patterns",
                limit: MAX_QUERY_ITEMS as u64,
            });
        }
        Ok(())
    }

    #[must_use]
    pub fn patterns(&self) -> &[PatternSource] {
        &self.patterns
    }

    /// The definition the view opens on when the address names none: the
    /// question page's default, the catalog's first definition that is not
    /// a count of single tokens by a key, when the table counts it.
    #[must_use]
    pub fn default_pattern(&self) -> Option<&str> {
        self.default_pattern.as_deref()
    }

    #[must_use]
    pub fn workbench(&self) -> Option<&str> {
        self.workbench.as_deref()
    }

    fn pattern_index(&self, name: &str) -> Result<usize, QueryError> {
        self.patterns
            .iter()
            .position(|pattern| pattern.name == name)
            .ok_or_else(|| QueryError::UnknownPattern(name.to_owned()))
    }

    fn key_index(&self, key: &str) -> Result<usize, QueryError> {
        Ok(self
            .table_documents
            .key(key)
            .ok_or_else(|| std::io::Error::other(format!("{key} is not a dimension")))?)
    }

    fn admission_mask(
        &self,
        clause: Option<&ScopeClause>,
        cancellation: &CancellationFlag,
    ) -> Result<DocumentMask, QueryError> {
        check_cancellation(cancellation)?;
        let Some(clause) = clause else {
            return Ok(self.table.mask(|_| true));
        };
        let numbered = clause
            .metadata_keys()
            .into_iter()
            .map(|key| {
                let name = key.strip_prefix("@document.")?;
                Some((name.to_owned(), self.table_documents.key(name)?))
            })
            .collect::<Option<Vec<_>>>();
        let Some(numbered) = numbered.filter(|_| !clause.requires_sentence_values()) else {
            return self.mask_from_metadata(clause, cancellation);
        };
        let mut batches = self.table_documents.slot_ranges(numbered.len());
        let mut batch = 0..0;
        let mut columns = Vec::with_capacity(numbered.len());
        // Slots identify values across windows. Keep at most 1 MiB of key data per filter.
        const MAX_VERDICTS: usize = 4096;
        const MAX_KEY_WORDS: usize = 64;
        let mut verdicts = HashMap::<Box<[u32]>, bool>::new();
        let mut texts = HashMap::<(usize, u32), String>::new();
        let mut budget = ProjectionBudget::default();
        let mut stored = Vec::new();
        self.table.try_mask(|position, _| {
            check_cancellation(cancellation)?;
            if position == batch.end {
                batch = batches
                    .next()
                    .expect("slot ranges cover all table documents");
                columns.clear();
                for (_, key) in &numbered {
                    check_cancellation(cancellation)?;
                    columns.push(self.table_documents.slot_window(*key, batch.clone())?);
                }
            }
            let local = position - batch.start;
            stored.clear();
            for column in &columns {
                let slots = column.stored(local);
                stored.push(slots.len() as u32);
                stored.extend_from_slice(slots);
            }
            if stored.len() <= MAX_KEY_WORDS
                && let Some(verdict) = verdicts.get(stored.as_slice())
            {
                return Ok(*verdict);
            }
            let mut metadata = Vec::with_capacity(numbered.len());
            for ((name, key), column) in numbered.iter().zip(&columns) {
                let Some((list, slots)) = column.value(local) else {
                    continue;
                };
                let mut scalars = Vec::with_capacity(slots.len());
                for slot in slots {
                    let text = if let Some(text) = texts.get(&(*key, *slot)) {
                        text.clone()
                    } else {
                        let text = self.table_documents.value(*key, *slot)?;
                        budget.charge(&text)?;
                        texts.insert((*key, *slot), text.clone());
                        text
                    };
                    scalars.push(MetadataScalar::String(text));
                }
                let value = if list {
                    MetadataValue::Scalars(scalars.into())
                } else {
                    MetadataValue::Scalar(scalars.swap_remove(0))
                };
                metadata.push((name.clone(), value));
            }
            let verdict = clause.evaluate_document(&metadata.into_iter().collect::<Metadata>())
                == DocumentOutcome::Decided(Verdict::Admitted);
            if stored.len() <= MAX_KEY_WORDS {
                if verdicts.len() == MAX_VERDICTS {
                    verdicts.clear();
                }
                verdicts.insert(stored.as_slice().into(), verdict);
            }
            Ok(verdict)
        })
    }

    fn missing_documents(
        &self,
        key: &str,
        others: &DocumentMask,
        cancellation: &CancellationFlag,
    ) -> Result<u64, QueryError> {
        let mut missing = 0;
        if let Some(index) = self.table_documents.key(key) {
            for range in self.table_documents.slot_ranges(1) {
                check_cancellation(cancellation)?;
                missing += self
                    .table_documents
                    .missing_positions(index, range)?
                    .filter(|&position| others.admits(position))
                    .count() as u64;
            }
        } else {
            let mut reader = self.documents.reader()?;
            for (position, &id) in self.table.document_ids().iter().enumerate() {
                check_cancellation(cancellation)?;
                if others.admits(position) && lookup(&reader.document(id)?, key).is_none() {
                    missing += 1;
                }
            }
        }
        Ok(missing)
    }

    fn mask_from_metadata(
        &self,
        clause: &ScopeClause,
        cancellation: &CancellationFlag,
    ) -> Result<DocumentMask, QueryError> {
        let mut reader = self.documents.reader()?;
        self.table.try_mask(|_, id| {
            check_cancellation(cancellation)?;
            let metadata = reader.document(id)?;
            Ok(clause.evaluate_document(&metadata) == DocumentOutcome::Decided(Verdict::Admitted))
        })
    }

    fn commands(&self, clause: &str, pattern: &str, key: &KeyEquals) -> (String, String) {
        let keys = key
            .fields()
            .iter()
            .map(|(field, value)| format!("{field}={value}"))
            .collect::<Vec<_>>();
        let mut options = vec![("--where", clause)];
        if !keys.is_empty() {
            options.push(("--select", pattern));
            options.extend(keys.iter().map(|key| ("--key", key.as_str())));
        }
        let command = self.ling_command(LingInvocation::new(["table"]), &options);
        if keys.is_empty() {
            options.push(("--select", pattern));
        }
        let recompute_command = self.recompute_command(LingInvocation::new(["table"]), &options);
        (command, recompute_command)
    }

    fn ling_command(&self, head: LingInvocation, options: &[(&str, &str)]) -> String {
        let Some([table, corpus, catalog]) = &self.command_inputs else {
            return String::new();
        };
        self.count_command(head.quoted(table), corpus, catalog, options)
    }

    fn recompute_command(&self, head: LingInvocation, options: &[(&str, &str)]) -> String {
        let Some([_, corpus, catalog]) = &self.command_inputs else {
            return String::new();
        };
        let Ok(key) = serde_json::to_string(self.table.key()) else {
            return String::new();
        };
        self.count_command(head.option("--recompute", key), corpus, catalog, options)
    }

    fn count_command(
        &self,
        head: LingInvocation,
        corpus: &str,
        catalog: &str,
        options: &[(&str, &str)],
    ) -> String {
        let command = options
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .fold(
                head.setting("--top", PAGE_ROWS.to_string()),
                |command, (flag, value)| command.option(flag, value),
            )
            .option("--corpus", corpus)
            .option("--patterns", catalog)
            .to_shell();
        if self.binds_vectors {
            format!("LINGREP_VECTORS_PATH=VECTORS.vec {command}")
        } else {
            command
        }
    }

    /// Answers `query` over `dimensions`, the dimensions of this pair's
    /// corpus.
    ///
    /// # Errors
    ///
    /// An unknown pattern, a table that fails to read, or a query above the
    /// resource limits. An offset at or past the last entry is an empty
    /// page, not an error.
    pub fn answer(
        &self,
        dimensions: &[Dimension],
        query: &Query,
        cancellation: &CancellationFlag,
    ) -> Result<Outcome, QueryError> {
        let pattern = self.pattern_index(&query.pattern)?;
        let past_end = query.offset >= self.table.pattern_range(pattern)?.len();
        let scope =
            match DocumentScope::resolve(dimensions, &query.conditions, query.clause.as_deref()) {
                Ok(scope) => scope,
                Err(unsupported) => return Ok(Outcome::Unsupported(unsupported)),
            };
        let key = KeyEquals::new(query.key.clone().into_iter().collect());
        if let Err(error) = self.table.check_key_equals(pattern, &key)? {
            return Ok(Outcome::Unsupported(Unsupported::KeyField {
                message: error.to_string(),
            }));
        }
        self.admit_query()?;
        let mask = self.admission_mask(scope.parsed.as_ref(), cancellation)?;
        check_cancellation(cancellation)?;
        let subset = if key.is_empty() {
            None
        } else {
            match self.table.key_subset(pattern, &mask, &key, cancellation)? {
                Ok(subset) => Some(Subset {
                    occurrences: subset.occurrences,
                    works: subset.works,
                    entries: subset.entries,
                }),
                Err(error) => {
                    return Ok(Outcome::Unsupported(Unsupported::KeyField {
                        message: error.to_string(),
                    }));
                }
            }
        };
        let total = self.table.pattern_total(pattern, &mask, cancellation)?;
        let mut kept = BTreeMap::new();
        for &(key, _) in &scope.written {
            let others = match scope.without(key) {
                Ok(others) => others,
                Err(unsupported) => return Ok(Outcome::Unsupported(unsupported)),
            };
            let others = self.admission_mask(others.as_ref(), cancellation)?;
            let excluded_missing_field_documents =
                if matches!(query.conditions.get(key), Some(Condition::Out { .. })) {
                    self.missing_documents(key, &others, cancellation)?
                } else {
                    0
                };
            check_cancellation(cancellation)?;
            let of = self
                .table
                .pattern_total(pattern, &others, cancellation)?
                .occurrences;
            kept.insert(
                key.to_owned(),
                Kept {
                    kept: total.occurrences,
                    of,
                    excluded_missing_field_documents,
                },
            );
        }
        let budget = Arc::new(TempBudget::new(MAX_TEMP_BYTES));
        let entries: Box<dyn Iterator<Item = Result<TopRow, CountTableError>> + '_> = if past_end {
            Box::new(
                self.table
                    .unranked_pattern_rows(pattern, &mask, cancellation)?,
            )
        } else {
            Box::new(self.table.ranked_pattern_rows(
                pattern,
                &mask,
                SPILL_POLICY,
                Arc::clone(&budget),
                cancellation,
            )?)
        };
        let mut reordered = (!past_end && query.sort != Sort::Count)
            .then(|| SortedRunCounts::<ViewRow>::with_policy(SPILL_POLICY, budget))
            .transpose()?;
        if let Some(reordered) = &mut reordered {
            reordered.set_cancellation(cancellation.clone());
        }
        let limit = if query.limit == 0 {
            PAGE_ROWS
        } else {
            query.limit.min(MAX_PAGE_ROWS)
        };
        let mut page = Vec::with_capacity(limit);
        let mut entry_count = 0;
        let mut matching = 0;
        for entry in entries {
            let entry = entry?;
            match self.table.key_admits(pattern, entry.entry, &key)? {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    return Ok(Outcome::Unsupported(Unsupported::KeyField {
                        message: error.to_string(),
                    }));
                }
            }
            entry_count += 1;
            let text = if (query.sort == Sort::Key && !past_end) || !query.filter.is_empty() {
                let group = self.table.bounded_group(entry.entry, MAX_QUERY_ITEMS)?;
                ProjectionBudget::default().group(&group)?;
                group_text(&group)
            } else {
                String::new()
            };
            if !query.filter.is_empty() && !text.contains(&query.filter) {
                continue;
            }
            matching += 1;
            let row = ViewRow {
                order: match query.sort {
                    Sort::Count => ViewOrder::Count,
                    Sort::Works => ViewOrder::Works(u64::MAX - entry.works),
                    Sort::Key => ViewOrder::Key(text),
                },
                rank: entry_count,
                entry: entry.entry,
                count: entry.count,
                works: entry.works,
            };
            if let Some(reordered) = &mut reordered {
                reordered.add(row, 1)?;
            } else if matching > query.offset as u64 && page.len() < limit {
                page.push(row);
            }
        }
        if let Some(reordered) = reordered {
            let mut rows = reordered.into_sorted_drain()?;
            let mut offset = query.offset;
            while let Some((mut row, _)) = rows.next_entry()? {
                if cancellation.is_cancelled() {
                    return Err(CountTableError::Cancelled.into());
                }
                if offset > 0 {
                    offset -= 1;
                    continue;
                }
                row.order = ViewOrder::Count;
                page.push(row);
                if page.len() == limit {
                    break;
                }
            }
        }
        let mut projection = ProjectionBudget::default();
        let rows = page
            .into_iter()
            .map(|row| {
                let group = self.table.bounded_group(row.entry, MAX_QUERY_ITEMS)?;
                projection.group(&group)?;
                Ok(Row {
                    rank: row.rank,
                    group: group_value(&group),
                    text: group_text(&group),
                    count: row.count,
                    works: row.works,
                })
            })
            .collect::<Result<_, QueryError>>()?;
        let admission = self.table.top(&mask, 0)?;
        let (command, recompute_command) = self.commands(scope.source(), &query.pattern, &key);
        Ok(Outcome::Answer(Answer {
            command,
            recompute_command,
            clause: scope.source().to_owned(),
            occurrences: total.occurrences,
            works: total.works,
            documents_admitted: admission.documents_admitted,
            tokens_admitted: admission.tokens_admitted,
            entries: entry_count,
            matching,
            kept,
            subset,
            rows,
        }))
    }

    /// Pages values by descending occurrences then value, including zero counts.
    /// Counts apply every condition except the active key's; selected values are
    /// returned separately even when they fall outside the page or text filter.
    ///
    /// # Errors
    ///
    /// An unknown pattern, a table that fails to read, a query above the
    /// resource limits, or a raised `cancellation`.
    pub fn values(
        &self,
        dimensions: &[Dimension],
        pattern: &str,
        key: &str,
        conditions: &BTreeMap<String, Condition>,
        query: &ValueQuery,
        cancellation: &CancellationFlag,
    ) -> Result<Result<ValuePage, Unsupported>, QueryError> {
        let pattern = self.pattern_index(pattern)?;
        if !dimensions.iter().any(|dimension| dimension.key == key) {
            return Ok(Err(Unsupported::UnknownKey {
                key: key.to_owned(),
            }));
        }
        self.admit_query()?;
        let scope = match DocumentScope::from_conditions(dimensions, conditions, Some(key)) {
            Ok(scope) => scope,
            Err(unsupported) => return Ok(Err(unsupported)),
        };
        let mask = self.admission_mask(scope.parsed.as_ref(), cancellation)?;
        let index = self.key_index(key)?;
        let mut counts = self.table.masked_pattern_counts(pattern, &mask)?;
        let budget = Arc::new(TempBudget::new(MAX_TEMP_BYTES));
        let mut values = SortedRunCounts::<u32>::with_policy(SPILL_POLICY, Arc::clone(&budget))?;
        values.set_cancellation(cancellation.clone());
        for range in self.table_documents.slot_ranges(1) {
            let batch = self.table_documents.slot_window(index, range)?;
            for (slots, count) in batch.rows().zip(counts.by_ref()) {
                check_cancellation(cancellation)?;
                let weight = count.unwrap_or_default();
                for &slot in slots {
                    values.add(
                        slot,
                        usize::try_from(weight).map_err(std::io::Error::other)?,
                    )?;
                }
            }
        }
        let mut selected = match conditions.get(key) {
            Some(Condition::In { v } | Condition::Out { v }) => v
                .iter()
                .map(|value| (value.clone(), 0))
                .collect::<BTreeMap<_, _>>(),
            _ => BTreeMap::new(),
        };
        let mut values = values.into_sorted_drain()?;
        let mut ordered =
            SortedRunCounts::<(Reverse<u64>, u32)>::with_policy(SPILL_POLICY, budget)?;
        ordered.set_cancellation(cancellation.clone());
        let mut matching = 0;
        while let Some((slot, count)) = values.next_entry()? {
            check_cancellation(cancellation)?;
            let value = self.table_documents.value(index, slot)?;
            if value.contains('"') {
                continue;
            }
            if let Some(selected_count) = selected.get_mut(&value) {
                *selected_count = count as u64;
            }
            if !value.contains(&query.filter) {
                continue;
            }
            matching += 1;
            ordered.add((Reverse(count as u64), slot), 1)?;
        }
        let mut rows = ordered.into_sorted_drain()?;
        let limit = if query.limit == 0 {
            PAGE_ROWS
        } else {
            query.limit.min(MAX_PAGE_ROWS)
        };
        let mut values = Vec::with_capacity(limit);
        let mut offset = query.offset;
        let mut projection = ProjectionBudget::default();
        for value in selected.keys() {
            projection.charge(value)?;
        }
        while let Some(((Reverse(count), slot), _)) = rows.next_entry()? {
            check_cancellation(cancellation)?;
            if offset > 0 {
                offset -= 1;
                continue;
            }
            let value = self.table_documents.value(index, slot)?;
            projection.charge(&value)?;
            values.push((value, count));
            if values.len() == limit {
                break;
            }
        }
        Ok(Ok(ValuePage {
            values,
            selected: selected.into_iter().collect(),
            matching,
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn one_pair_views() -> (tempfile::TempDir, FrequencyViews) {
        let (directory, pair) = table_pair(vec!["v".into()], surface_schema(), Box::new([]));
        let views = FrequencyViews {
            pairs: vec![pair],
            ..FrequencyViews::default()
        };
        (directory, views)
    }

    pub(super) fn table_pair(
        values: Vec<String>,
        schema: lingrep_corpus::GroupSchema,
        metadata: Metadata,
    ) -> (tempfile::TempDir, FrequencyPair) {
        table_pair_documents(values, schema, vec![metadata])
    }

    pub(super) fn table_pair_documents(
        values: Vec<String>,
        schema: lingrep_corpus::GroupSchema,
        metadata: Vec<Metadata>,
    ) -> (tempfile::TempDir, FrequencyPair) {
        use lingrep_corpus::{CountTableWriter, DocumentTotals};
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("table");
        let key = CountTableKey {
            analysis_identity: lingrep_corpus::AnalysisIdentity::from_bytes([0x0a; 32]),
            catalog_fingerprint: "catalog".into(),
            matcher_revision: "matcher".into(),
        };
        let mut writer = CountTableWriter::create(
            &path,
            key.clone(),
            vec!["p".into()],
            vec![schema],
            &values,
            &(0..metadata.len())
                .map(|index| DocumentTotals {
                    document_id: index as u64,
                    sentences: 1,
                    tokens: 1,
                })
                .collect::<Vec<_>>(),
        )
        .expect("writer");
        for index in 0..values.len() {
            writer.begin_entry(0, 0, &[index as u32]).expect("entry");
            for document in 0..metadata.len() {
                writer
                    .add_sentence(document as u32, document as u64, 1)
                    .expect("sentence");
            }
        }
        writer
            .finish(&lingrep_core::execution::CancellationFlag::new())
            .expect("finish")
            .publish()
            .expect("publish");
        let table = CountTable::open(&path, &key)
            .expect("table")
            .into_verified()
            .expect("verify");
        let budget = Arc::new(TempBudget::new(MAX_TEMP_BYTES));
        let mut writer = documents::Writer::new(Arc::clone(&budget)).expect("metadata writer");
        for (id, metadata) in metadata.iter().enumerate() {
            writer
                .push(id as u64, id as u64..id as u64 + 1, metadata)
                .expect("metadata");
        }
        let documents = Arc::new(writer.finish().expect("metadata store"));
        let keys = metadata
            .iter()
            .flat_map(|metadata| metadata.iter().map(|(key, _)| key.clone()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let table_documents = documents::TableDocuments::build(
            &mut documents.reader().expect("reader"),
            table.document_ids(),
            &keys,
            value_texts,
            &budget,
        )
        .expect("table documents");
        (
            directory,
            FrequencyPair {
                corpus: CorpusName::parse("default").expect("corpus"),
                corpus_display: "default".into(),
                catalog: "p.lx".into(),
                source: String::new(),
                table,
                command_inputs: Some([
                    "table.lingtable".into(),
                    "corpus.lingcorpus".into(),
                    "catalog.lx".into(),
                ]),
                binds_vectors: false,
                documents,
                table_documents,
                patterns: vec![PatternSource {
                    name: "p".into(),
                    source: None,
                    key_fields: Vec::new(),
                }],
                default_pattern: None,
                workbench: None,
                matcher: None,
            },
        )
    }

    pub(super) fn surface_schema() -> lingrep_corpus::GroupSchema {
        lingrep_corpus::GroupSchema {
            kind: lingrep_corpus::GroupKind::Surface,
            names: Vec::new(),
        }
    }

    #[test]
    fn one_row_pages_accept_large_entry_tables() {
        for entries in [100_000, 100_001] {
            let (_directory, pair) = table_pair(
                (0..entries).map(|n| format!("v{n:06}")).collect(),
                surface_schema(),
                Box::new([]),
            );
            let result = pair.answer(
                &[],
                &Query {
                    pattern: "p".into(),
                    limit: 1,
                    ..Query::default()
                },
                &CancellationFlag::new(),
            );
            let Ok(Outcome::Answer(answer)) = result else {
                panic!("admitted table failed");
            };
            assert_eq!(answer.rows.len(), 1);
            assert_eq!(answer.entries, entries);
            assert_eq!(answer.occurrences, entries);
        }
    }

    #[test]
    fn a_raised_cancellation_stops_a_contrast_query() {
        let (_directory, pair) = table_pair(
            (0..3).map(|n| format!("v{n:06}")).collect(),
            surface_schema(),
            Box::new([]),
        );
        let cancelled = CancellationFlag::new();
        cancelled.cancel();
        let query = ContrastQuery {
            pattern: "p".into(),
            ..ContrastQuery::default()
        };
        assert!(matches!(
            pair.contrast(&[], &query, &cancelled),
            Err(QueryError::Table(
                lingrep_corpus::CountTableError::Cancelled
            ))
        ));
    }

    #[test]
    fn contrast_pages_across_the_spill_threshold_match_the_full_ranking() {
        let entries = MAX_QUERY_ITEMS + 5;
        let (_directory, pair) = table_pair(
            (0..entries).map(|n| format!("v{n:06}")).collect(),
            surface_schema(),
            Box::new([]),
        );
        let page = |offset| {
            let query = ContrastQuery {
                pattern: "p".into(),
                offset,
                limit: 10,
                ..ContrastQuery::default()
            };
            pair.contrast(&[], &query, &CancellationFlag::new())
        };
        for offset in [MAX_QUERY_ITEMS - 8, MAX_QUERY_ITEMS, MAX_QUERY_ITEMS + 1] {
            let Ok(Ok(answer)) = page(offset) else {
                panic!("contrast page failed");
            };
            assert_eq!(answer.entries, entries as u64);
            let expected = (offset..entries.min(offset + 10)).collect::<Vec<_>>();
            assert_eq!(
                answer.rows.iter().map(|row| row.rank).collect::<Vec<_>>(),
                expected.iter().map(|at| *at as u64 + 1).collect::<Vec<_>>()
            );
            assert_eq!(
                answer
                    .rows
                    .iter()
                    .map(|row| row.text.clone())
                    .collect::<Vec<_>>(),
                expected
                    .iter()
                    .map(|at| format!("v{at:06}"))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn frequency_pages_reach_the_last_entry_beyond_the_projection_limit() {
        let entries = MAX_QUERY_ITEMS + 5;
        let (_directory, pair) = table_pair(
            (0..entries).map(|n| format!("v{n:06}")).collect(),
            surface_schema(),
            Box::new([]),
        );
        let query = |offset| Query {
            pattern: "p".into(),
            offset,
            limit: 10,
            ..Query::default()
        };
        let never = CancellationFlag::new();
        let Ok(Outcome::Answer(answer)) = pair.answer(&[], &query(MAX_QUERY_ITEMS + 1), &never)
        else {
            panic!("the last page is reachable");
        };
        assert_eq!(
            answer.rows.iter().map(|row| row.rank).collect::<Vec<_>>(),
            (MAX_QUERY_ITEMS as u64 + 2..=entries as u64).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_raised_cancellation_stops_admission_values_and_profile() {
        let documents = vec![
            metadata(&[("genre", serde_json::json!("essay"))]),
            metadata(&[("genre", serde_json::json!("novel"))]),
        ];
        let (_directory, pair) =
            table_pair_documents(vec!["x".into()], surface_schema(), documents);
        let dimensions = [categorical("genre", false)];
        let raised = CancellationFlag::new();
        raised.cancel();
        let cancelled = |error: QueryError| {
            matches!(
                error,
                QueryError::Table(lingrep_corpus::CountTableError::Cancelled)
            )
        };

        let all = pair.table.mask(|_| true);
        for key in ["genre", "unindexed"] {
            assert!(cancelled(
                pair.missing_documents(key, &all, &raised)
                    .expect_err("exclusions")
            ));
        }
        for clause in ["@document.genre = essay", "@section = intro"] {
            let clause = ScopeClause::parse(clause).expect("clause");
            assert!(cancelled(
                pair.admission_mask(Some(&clause), &raised)
                    .expect_err("admission")
            ));
        }
        assert!(cancelled(
            pair.values(
                &dimensions,
                "p",
                "genre",
                &BTreeMap::new(),
                &ValueQuery::default(),
                &raised,
            )
            .map(|_| ())
            .expect_err("values")
        ));
        for dimensions in [&dimensions[..], &[][..]] {
            assert!(cancelled(
                pair.profile(
                    dimensions,
                    "p",
                    &serde_json::json!({"kind": "surface", "value": "x"}),
                    &Scope::default(),
                    &raised,
                )
                .map(|_| ())
                .expect_err("profile")
            ));
        }
    }

    #[test]
    fn a_frequency_offset_at_or_past_the_last_entry_is_an_empty_page() {
        let (_directory, pair) = table_pair(
            (0..12).map(|n| format!("v{n:06}")).collect(),
            surface_schema(),
            Box::new([]),
        );
        let never = CancellationFlag::new();
        for sort in [Sort::Count, Sort::Works, Sort::Key] {
            for filter in ["", "v00000"] {
                let query = |offset| Query {
                    pattern: "p".into(),
                    sort,
                    filter: filter.into(),
                    offset,
                    ..Query::default()
                };
                let Ok(Outcome::Answer(first)) = pair.answer(&[], &query(0), &never) else {
                    panic!("the first page is answered");
                };
                assert_eq!(first.entries, 12);
                for offset in [12, 13, MAX_QUERY_ITEMS + 1, usize::MAX] {
                    let Ok(Outcome::Answer(past)) = pair.answer(&[], &query(offset), &never) else {
                        panic!("{sort:?} {filter:?} offset {offset} is answered");
                    };
                    assert!(past.rows.is_empty(), "{sort:?} {filter:?} {offset}");
                    assert_eq!(
                        (past.entries, past.matching, past.occurrences, past.works),
                        (
                            first.entries,
                            first.matching,
                            first.occurrences,
                            first.works
                        ),
                        "{sort:?} {filter:?} {offset}"
                    );
                    assert_eq!(past.command, first.command);
                }
            }
        }
    }

    #[test]
    fn a_raised_cancellation_stops_a_frequency_query() {
        let (_directory, pair) = table_pair(
            (0..3).map(|n| format!("v{n:06}")).collect(),
            surface_schema(),
            Box::new([]),
        );
        let raised = CancellationFlag::new();
        raised.cancel();
        let query = Query {
            pattern: "p".into(),
            ..Query::default()
        };
        assert!(matches!(
            pair.answer(&[], &query, &raised),
            Err(QueryError::Table(
                lingrep_corpus::CountTableError::Cancelled
            ))
        ));
    }

    #[test]
    fn a_contrast_offset_at_or_past_the_last_entry_is_an_empty_page() {
        let (_directory, pair) = table_pair(
            (0..12).map(|n| format!("v{n:06}")).collect(),
            surface_schema(),
            Box::new([]),
        );
        let never = CancellationFlag::new();
        let query = |offset| ContrastQuery {
            pattern: "p".into(),
            offset,
            ..ContrastQuery::default()
        };
        let Ok(Ok(first)) = pair.contrast(&[], &query(0), &never) else {
            panic!("the first page is answered");
        };
        assert_eq!(first.entries, 12);
        for offset in [12, 13, MAX_QUERY_ITEMS + 1, usize::MAX] {
            let Ok(Ok(past)) = pair.contrast(&[], &query(offset), &never) else {
                panic!("offset {offset} is answered");
            };
            assert!(past.rows.is_empty(), "{offset}");
            assert_eq!(past.entries, first.entries, "{offset}");
            assert_eq!(past.relation, first.relation);
            assert_eq!(past.command, first.command);
        }
    }

    #[test]
    fn individual_row_payloads_are_bounded_before_projection() {
        for (length, resource) in [
            (32 * 1024 * 1024 + 1, "projected bytes"),
            (64 * 1024 * 1024 + 1, "projected bytes"),
        ] {
            let (_directory, pair) =
                table_pair(vec!["x".repeat(length)], surface_schema(), Box::new([]));
            assert!(
                matches!(pair.answer(&[], &Query { pattern: "p".into(), limit: 1, ..Query::default() }, &CancellationFlag::new()), Err(error) if error.to_string().contains(resource))
            );
        }
        let (_directory, pair) = table_pair(
            vec!["x".into()],
            lingrep_corpus::GroupSchema {
                kind: lingrep_corpus::GroupKind::Key,
                names: vec!["n".repeat(32 * 1024 * 1024 + 1)],
            },
            Box::new([]),
        );
        assert!(
            matches!(pair.answer(&[], &Query { pattern: "p".into(), limit: 1, ..Query::default() }, &CancellationFlag::new()), Err(error) if error.to_string().contains("projected bytes"))
        );
    }

    #[test]
    fn unreturned_large_groups_do_not_block_count_or_works_pages() {
        let (_directory, pair) = table_pair(
            vec!["a".into(), "z".repeat(MAX_PROJECTED_BYTES + 1)],
            surface_schema(),
            Box::new([]),
        );
        for sort in [Sort::Count, Sort::Works] {
            let Outcome::Answer(answer) = pair
                .answer(
                    &[],
                    &Query {
                        pattern: "p".into(),
                        sort,
                        limit: 1,
                        ..Query::default()
                    },
                    &CancellationFlag::new(),
                )
                .expect("query")
            else {
                panic!("supported")
            };
            assert_eq!(answer.rows[0].text, "a");
            assert_eq!(answer.entries, 2);
        }
    }

    #[test]
    fn profile_and_picker_apply_every_filter_except_the_one_being_counted() {
        use serde_json::json;
        let documents = [
            ("essay", "ja", "A"),
            ("novel", "ja", "B"),
            ("essay", "en", "C"),
        ]
        .map(|(genre, lang, author)| {
            metadata(&[
                ("genre", json!(genre)),
                ("language", json!(lang)),
                ("author", json!(author)),
            ])
        });
        let (_directory, pair) =
            table_pair_documents(vec!["x".into()], surface_schema(), documents.into());
        let dimensions = ["language", "genre", "author"].map(|key| categorical(key, false));
        let include = |v: &[&str]| Condition::In { v: values(v) };
        let conditions = BTreeMap::from([
            ("genre".into(), include(&["essay"])),
            ("language".into(), include(&["ja"])),
            ("author".into(), include(&[])),
        ]);
        let cancel = CancellationFlag::new();
        let group = json!({"kind":"surface","value":"x"});
        let profile = pair
            .profile(
                &dimensions,
                "p",
                &group,
                &Scope {
                    conditions: conditions.clone(),
                    clause: None,
                },
                &cancel,
            )
            .expect("profile")
            .expect("supported");
        assert_eq!(
            profile.clause,
            r#"@document.language = "ja" & @document.genre = "essay""#
        );
        assert_eq!((profile.count, profile.works), (1, 1));
        assert_eq!(profile.charts.len(), dimensions.len());
        let expected = [vec!["en", "ja"], vec!["essay", "novel"], vec!["A"]];
        let query = ValueQuery::default();
        for (chart, expected) in profile.charts.iter().zip(expected) {
            let entry::Chart::Categorical { key, bars, .. } = chart else {
                panic!("categorical chart")
            };
            let page = pair
                .values(&dimensions, "p", key, &conditions, &query, &cancel)
                .expect("picker")
                .expect("supported");
            let counts = page
                .values
                .iter()
                .filter(|(_, n)| *n > 0)
                .map(|(v, n)| (v.as_str(), *n));
            let chart_counts = bars
                .iter()
                .map(|b| (b.value.as_deref().expect("value"), b.count));
            let expected = expected.into_iter().map(|v| (v, 1)).collect::<Vec<_>>();
            assert_eq!(counts.collect::<Vec<_>>(), expected, "{key}");
            assert_eq!(chart_counts.collect::<Vec<_>>(), expected, "{key}");
        }
    }

    #[test]
    fn value_pages_keep_ties_zero_counts_and_off_page_selections() {
        use serde_json::json;
        let documents = vec![
            metadata(&[
                ("tags", json!(["b", "b", "a", "a\"", "猫"])),
                ("lang", json!("ja")),
            ]),
            metadata(&[("tags", json!(["猫"])), ("lang", json!("ja"))]),
            metadata(&[("tags", json!(["c"])), ("lang", json!("en"))]),
            metadata(&[("tags", json!([]))]),
            metadata(&[]),
        ];
        let (_directory, pair) =
            table_pair_documents(vec!["x".into()], surface_schema(), documents);
        let dimensions = [categorical("tags", true), categorical("lang", false)];
        let conditions = BTreeMap::from([
            (
                "tags".into(),
                Condition::In {
                    v: values(&["猫", "missing"]),
                },
            ),
            ("lang".into(), Condition::In { v: values(&["ja"]) }),
        ]);
        let query = ValueQuery {
            offset: 1,
            limit: 3,
            ..ValueQuery::default()
        };
        let page = pair
            .values(
                &dimensions,
                "p",
                "tags",
                &conditions,
                &query,
                &CancellationFlag::new(),
            )
            .expect("query")
            .expect("supported");
        assert_eq!(page.matching, 4);
        assert_eq!(
            page.values,
            [("a".into(), 1), ("b".into(), 1), ("c".into(), 0)]
        );
        assert_eq!(page.selected, [("missing".into(), 0), ("猫".into(), 2)]);
    }

    #[test]
    fn facet_pages_and_search_accept_large_vocabularies_and_repeated_values() {
        let dimension = categorical("genre", true);
        let documents = (0..10_001)
            .map(|n| {
                metadata(&[(
                    "genre",
                    serde_json::json!([format!("v{n:05}"), format!("v{n:05}")]),
                )])
            })
            .collect();
        let (_directory, pair) =
            table_pair_documents(vec!["x".into()], surface_schema(), documents);
        let result = pair
            .values(
                std::slice::from_ref(&dimension),
                "p",
                "genre",
                &BTreeMap::new(),
                &ValueQuery {
                    offset: 10_000,
                    limit: 1,
                    ..ValueQuery::default()
                },
                &CancellationFlag::new(),
            )
            .expect("query")
            .expect("supported");
        assert_eq!(result.matching, 10_001);
        assert_eq!(result.values, [("v10000".into(), 1)]);
        let conditions = [(
            "genre".into(),
            Condition::In {
                v: vec!["v00000".into()],
            },
        )]
        .into_iter()
        .collect();
        let filtered = pair
            .values(
                &[dimension],
                "p",
                "genre",
                &conditions,
                &ValueQuery {
                    filter: "v10000".into(),
                    ..ValueQuery::default()
                },
                &CancellationFlag::new(),
            )
            .expect("query")
            .expect("supported");
        assert_eq!(filtered.values, result.values);
        assert_eq!(filtered.matching, 1);
        assert_eq!(filtered.selected, [("v00000".into(), 1)]);
        let documents = (0..513)
            .map(|_| metadata(&[("genre", serde_json::json!("x".repeat(64 * 1024)))]))
            .collect();
        let (_directory, pair) =
            table_pair_documents(vec!["x".into()], surface_schema(), documents);
        let repeated = pair
            .values(
                &[categorical("genre", false)],
                "p",
                "genre",
                &BTreeMap::new(),
                &ValueQuery::default(),
                &CancellationFlag::new(),
            )
            .expect("query")
            .expect("supported");
        assert_eq!(repeated.values, [("x".repeat(64 * 1024), 513)]);
    }

    fn categorical(key: &str, list: bool) -> Dimension {
        Dimension {
            key: key.to_owned(),
            documents: 10,
            kind: DimensionKind::Categorical { list, values: 3 },
        }
    }

    fn values(v: &[&str]) -> Vec<String> {
        v.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn document_predicates_preserve_the_exact_field_name() {
        let condition = Condition::In {
            v: values(&["essay"]),
        };
        for key in [
            "文芸",
            "publication year",
            "tags,",
            "genre ",
            "genre = essay & @document.genre",
        ] {
            let source = predicate(&categorical(key, false), &condition)
                .unwrap()
                .unwrap();
            let clause = document_clause(&source).unwrap().unwrap();
            assert_eq!(
                clause.metadata_keys().into_iter().collect::<Vec<_>>(),
                [format!("@document.{key}")]
            );
            assert_eq!(
                clause.evaluate_document(&metadata(&[(key, serde_json::json!("essay"))])),
                DocumentOutcome::Decided(Verdict::Admitted)
            );
        }
        for key in ["", "a\"b", "a\nb", "a\rb", "a\0b"] {
            assert!(predicate(&categorical(key, false), &condition).is_err());
        }
    }

    #[test]
    fn each_condition_writes_the_predicate_ling_reads() {
        let range = Dimension {
            key: "year".to_owned(),
            documents: 10,
            kind: DimensionKind::Range {
                min: 1900.0,
                max: 2000.0,
            },
        };
        let cases = [
            (
                categorical("a", false),
                Condition::In { v: values(&["x"]) },
                Some("@document.a = \"x\""),
            ),
            (
                categorical("a", false),
                Condition::Out { v: values(&["x"]) },
                Some("@document.a != \"x\""),
            ),
            (
                categorical("a", false),
                Condition::In {
                    v: values(&["x", "y z"]),
                },
                Some("@document.a in {\"x\", \"y z\"}"),
            ),
            (
                categorical("a", false),
                Condition::Out {
                    v: values(&["x", "y"]),
                },
                Some("@document.a not in {\"x\", \"y\"}"),
            ),
            (
                categorical("t", true),
                Condition::In { v: values(&["x"]) },
                Some("@document.t contains \"x\""),
            ),
            (
                categorical("t", true),
                Condition::In {
                    v: values(&["x", "y"]),
                },
                Some("(@document.t contains \"x\" | @document.t contains \"y\")"),
            ),
            (
                categorical("t", true),
                Condition::Out {
                    v: values(&["x", "y"]),
                },
                Some("@document.t not contains \"x\" & @document.t not contains \"y\""),
            ),
            (
                categorical("a", false),
                Condition::In { v: Vec::new() },
                None,
            ),
            (range.clone(), Condition::Range { lo: None, hi: None }, None),
            (
                range.clone(),
                Condition::Range {
                    lo: Some(1950.into()),
                    hi: None,
                },
                Some("@document.year >= 1950"),
            ),
            (
                range,
                Condition::Range {
                    lo: Some(1950.into()),
                    hi: Some(1960.into()),
                },
                Some("@document.year >= 1950 & @document.year <= 1960"),
            ),
        ];
        for (dimension, condition, expected) in cases {
            let written = predicate(&dimension, &condition).expect("writable");
            assert_eq!(written.as_deref(), expected, "{condition:?}");
            if let Some(written) = written {
                document_clause(&written)
                    .expect("parses")
                    .expect("a clause");
            }
        }
    }

    #[test]
    fn a_value_with_a_double_quote_or_a_mismatched_condition_is_unsupported() {
        assert_eq!(
            predicate(
                &categorical("a", false),
                &Condition::In {
                    v: values(&["say \"hi\""])
                }
            ),
            Err(Unsupported::Unwritable {
                key: "a".into(),
                value: "say \"hi\"".into()
            })
        );
        assert_eq!(
            predicate(
                &categorical("a", false),
                &Condition::Range { lo: None, hi: None }
            ),
            Err(Unsupported::Shape { key: "a".into() })
        );
        assert_eq!(
            DocumentScope::from_conditions(
                &[categorical("a", false)],
                &BTreeMap::from([("b".to_owned(), Condition::In { v: Vec::new() })]),
                None
            )
            .err(),
            Some(Unsupported::UnknownKey { key: "b".into() })
        );
    }

    #[test]
    fn section_and_sentence_clauses_are_unsupported() {
        assert_eq!(
            document_clause("@section = methods").err(),
            Some(Unsupported::Section)
        );
        assert_eq!(
            document_clause("@sentence.speaker = A").err(),
            Some(Unsupported::Sentence)
        );
        assert!(matches!(
            document_clause("@document.a = "),
            Err(Unsupported::Syntax { .. })
        ));
        assert!(document_clause("  ").expect("empty").is_none());
    }

    fn metadata(fields: &[(&str, serde_json::Value)]) -> Metadata {
        metadata_from_json(
            serde_json::Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), value.clone()))
                    .collect(),
            ),
            "test",
        )
        .expect("metadata")
    }

    fn drawn_clause(tc: &hegel::TestCase, depth: u8) -> String {
        use hegel::generators;
        let literal = || {
            tc.draw(generators::sampled_from(vec![
                "\"a\"", "\"1\"", "\"2.5\"", "\"true\"", "1",
            ]))
        };
        if depth > 0 && tc.draw(generators::booleans()) {
            let left = drawn_clause(tc, depth - 1);
            let right = drawn_clause(tc, depth - 1);
            let joiner = tc.draw(generators::sampled_from(vec!["&", "|"]));
            return format!("({left} {joiner} {right})");
        }
        let key = tc.draw(generators::sampled_from(vec!["g", "t", "t", "n", "z"]));
        match tc.draw(generators::integers::<u8>().max_value(5)) {
            0 => format!("@document.{key} = {}", literal()),
            1 => format!("@document.{key} != {}", literal()),
            2 => format!(
                "@document.{key} {} {}",
                tc.draw(generators::sampled_from(vec!["<", "<=", ">", ">="])),
                tc.draw(generators::sampled_from(vec!["1", "2", "2.5"]))
            ),
            3 => format!("@document.{key} in {{{}, {}}}", literal(), literal()),
            4 => format!("@document.{key} not in {{{}}}", literal()),
            _ => format!(
                "@document.{key} {} {}",
                tc.draw(generators::sampled_from(vec!["contains", "not contains"])),
                literal()
            ),
        }
    }

    #[test]
    fn multicolumn_admission_matches_metadata_across_batch_boundaries() {
        use serde_json::json;
        let docs = (0..5003)
            .map(|i| {
                let mut fields = vec![("year", json!(1900 + i % 53)), ("genre", json!(i % 7))];
                fields.push(("serial", json!(i)));
                match i % 5 {
                    _ if i % 997 == 0 => fields.push(("tags", json!((0..70).collect::<Vec<_>>()))),
                    0 => (),
                    1 => fields.push(("tags", json!([]))),
                    2 => fields.push(("tags", json!(["a", "a", "b"]))),
                    _ => fields.push(("tags", json!(["b"]))),
                }
                metadata(&fields)
            })
            .collect();
        let (_directory, pair) = table_pair_documents(vec!["x".into()], surface_schema(), docs);
        for fields in [1, 2, 3, 1025] {
            let mut next = 0;
            for range in pair.table_documents.slot_ranges(fields) {
                assert_eq!(range.start, next);
                assert!(range.len() == 1 || range.len() * fields <= 1024);
                next = range.end;
            }
            assert_eq!(next, pair.table.document_ids().len());
        }
        let cancel = CancellationFlag::new();
        let selected = pair.table.mask(|id| id % 3 == 1);
        let missing = (0..5003)
            .filter(|id| id % 3 == 1 && id % 5 == 0 && id % 997 != 0)
            .count();
        assert_eq!(
            pair.missing_documents("tags", &selected, &cancel)
                .expect("missing tags"),
            missing as u64
        );
        for source in [
            "@document.year >= 1915",
            "@document.serial >= 4096",
            "@document.tags not contains a & @document.genre != 3",
            "(@document.year < 1925 | @document.genre = 4) & @document.tags contains a",
        ] {
            let clause = ScopeClause::parse(source).expect("clause");
            assert_eq!(
                pair.admission_mask(Some(&clause), &cancel)
                    .expect("numbered"),
                pair.mask_from_metadata(&clause, &cancel).expect("metadata"),
                "{source}"
            );
        }
    }

    #[hegel::test(test_cases = 400, derandomize = true)]
    fn admission_from_numbered_values_equals_admission_from_metadata(tc: hegel::TestCase) {
        use hegel::generators;
        let scalars = vec![
            serde_json::json!("a"),
            serde_json::json!("1"),
            serde_json::json!(1),
            serde_json::json!(2.5),
            serde_json::json!(true),
            serde_json::json!("true"),
        ];
        let documents = tc.draw(generators::integers::<usize>().min_value(1).max_value(10));
        let drawn = (0..documents)
            .map(|_| {
                let mut fields = Vec::new();
                for key in ["g", "n"] {
                    if tc.draw(generators::booleans()) {
                        fields.push((key, tc.draw(generators::sampled_from(scalars.clone()))));
                    }
                }
                if tc.draw(generators::booleans()) {
                    fields.push((
                        "t",
                        serde_json::Value::Array(tc.draw(
                            generators::vecs(generators::sampled_from(scalars.clone())).max_size(3),
                        )),
                    ));
                }
                metadata(&fields)
            })
            .collect();
        let (_directory, pair) = table_pair_documents(vec!["x".into()], surface_schema(), drawn);
        let source = drawn_clause(&tc, 2);
        let clause = ScopeClause::parse(&source).expect("clause");
        assert_eq!(
            pair.admission_mask(Some(&clause), &CancellationFlag::new())
                .expect("numbered"),
            pair.mask_from_metadata(&clause, &CancellationFlag::new())
                .expect("metadata"),
            "{source}"
        );
    }

    #[test]
    fn dimensions_are_ranges_shared_categories_and_lists_by_key() {
        let documents = (0..6)
            .map(|index| {
                metadata(&[
                    ("title", serde_json::json!(format!("t{index}"))),
                    ("year", serde_json::json!(1990 + index)),
                    (
                        "style",
                        serde_json::json!(if index % 2 == 0 { "old" } else { "new" }),
                    ),
                    (
                        "tags",
                        serde_json::json!(["a", if index < 3 { "b" } else { "c" }]),
                    ),
                    ("release", serde_json::json!("r1")),
                ])
            })
            .collect::<Vec<_>>();
        let dimensions = derive_dimensions(
            documents.into_iter().map(Ok),
            Arc::new(TempBudget::new(MAX_TEMP_BYTES)),
        )
        .expect("dimensions");
        let shapes = dimensions
            .iter()
            .map(|dimension| {
                (
                    dimension.key.as_str(),
                    serde_json::to_value(&dimension.kind).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            shapes,
            [
                (
                    "style",
                    serde_json::json!({"kind": "categorical", "list": false, "values": 2})
                ),
                (
                    "tags",
                    serde_json::json!({"kind": "categorical", "list": true, "values": 3})
                ),
                (
                    "year",
                    serde_json::json!({"kind": "range", "min": 1990.0, "max": 1995.0})
                ),
            ]
        );
    }

    #[test]
    fn definition_source_is_the_named_definition_with_its_annotations() {
        let source = "bundle group\n  category: \"main\"\nend\nfragment f := [text=a].\n\nuse @group\noverride category: \"local\"\nkey: [text]\npattern p := @f [].\npattern q := [].\n";
        assert_eq!(
            definition_source(source, "p").as_deref(),
            Some("use @group\noverride category: \"local\"\nkey: [text]\npattern p := @f [].")
        );
        assert_eq!(
            definition_source(source, "q").as_deref(),
            Some("pattern q := [].")
        );
        assert_eq!(definition_source(source, "absent"), None);
    }

    #[test]
    #[cfg(unix)]
    fn command_paths_hide_inputs_outside_the_shared_directory() {
        assert_eq!(
            command_paths([
                Path::new("/srv/table"),
                Path::new("/home/alice/private/corpus"),
                Path::new("/nix/store/catalog"),
            ]),
            Some([
                "TABLE.lingtable".into(),
                "CORPUS.lingcorpus".into(),
                "CATALOG.lx".into()
            ])
        );
        assert!(
            command_paths([
                Path::new("/srv/results/../../home/alice/private/table"),
                Path::new("/srv/results/corpus"),
                Path::new("/srv/results/catalog"),
            ])
            .is_none()
        );
        use std::os::unix::ffi::OsStrExt;
        let invalid = Path::new(std::ffi::OsStr::from_bytes(b"/srv/\xff"));
        assert!(
            command_paths([invalid, Path::new("/srv/corpus"), Path::new("/srv/catalog")]).is_none()
        );
    }

    #[test]
    fn displayed_table_and_contrast_commands_keep_their_flag_order() {
        let (_directory, pair) = table_pair(vec!["v".into()], surface_schema(), Box::new([]));
        let inputs = "--corpus 'corpus.lingcorpus' --patterns 'catalog.lx'";
        assert_eq!(
            pair.commands("", "p", &KeyEquals::new(Vec::new())).0,
            format!("ling table 'table.lingtable' --top 100 {inputs}")
        );
        assert_eq!(
            pair.commands(
                "@document.author = 'x'",
                "p",
                &KeyEquals::new(vec![
                    ("lemma".into(), "猫".into()),
                    ("upos".into(), "NOUN".into())
                ])
            )
            .0,
            format!(
                "ling table 'table.lingtable' --top 100 --where '@document.author = '\\''x'\\''' \
                 --select 'p' --key 'lemma=猫' --key 'upos=NOUN' {inputs}"
            )
        );
        assert_eq!(
            pair.contrast_commands(&["@document.year < 1940".into(), String::new()], "p")
                .0,
            format!(
                "ling contrast --table 'table.lingtable' --top 100 \
                 --where '@document.year < 1940' {inputs}"
            )
        );
        let recompute = pair.commands("", "p", &KeyEquals::new(Vec::new())).1;
        assert!(
            recompute.starts_with("ling table --recompute "),
            "{recompute}"
        );
        assert!(
            recompute.ends_with(&format!("--select 'p' {inputs}")),
            "{recompute}"
        );
        let bound = FrequencyPair {
            binds_vectors: true,
            ..pair
        };
        let (table, recompute) = bound.commands("", "p", &KeyEquals::new(Vec::new()));
        for command in [table, recompute] {
            assert!(
                command.starts_with("LINGREP_VECTORS_PATH=VECTORS.vec ling table "),
                "{command}"
            );
        }
        let hidden = FrequencyPair {
            command_inputs: None,
            ..bound
        };
        assert_eq!(
            hidden.commands("", "p", &KeyEquals::new(Vec::new())),
            (String::new(), String::new())
        );
    }

    #[test]
    fn definition_sources_extracts_every_pattern_in_one_parse() {
        let source = "bundle grp\n  category: \"main\"\nend\n\nuse @grp\nkey: [lemma]\npattern a := [upos=NOUN].\n# separator\npattern b := [upos=VERB].\noverride category: \"alt\"\npattern a := [upos=ADJ].\n";
        let sources = definition_sources(source);
        assert_eq!(
            sources.get("a").map(String::as_str),
            Some(
                "use @grp\nkey: [lemma]\npattern a := [upos=NOUN].\n\noverride category: \"alt\"\npattern a := [upos=ADJ]."
            )
        );
        assert_eq!(
            sources.get("b").map(String::as_str),
            Some("pattern b := [upos=VERB].")
        );
        assert!(!sources.contains_key("missing"));
    }
}
