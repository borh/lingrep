use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::coordinator::IndexReservation;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response, Sse, sse::Event};
use axum::{
    Json, Router,
    routing::{get, post},
};
use lingrep_cli_common::protocol::diagnostic::{
    DiagnosticData, DiagnosticEnvelope, DiagnosticEvent,
};
use lingrep_cli_common::protocol::query::QuerySelection;
use lingrep_core::token_match::BoundTokenSentence;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use serde_json::{Value, json};

mod difference;
mod export;
mod projection;
mod run_update;

use projection::{
    DocumentMetadata, OccurrenceOutput, ProjectionCatalog, SentenceProjection, project_occurrences,
    project_occurrences_with_provenance, provenance,
};

use run_update::RunUpdate;

use crate::coordinator::{CoordinatorView, RevisionRequest};
use crate::corpus_runtime::{CorpusIdentity, ReadyCorpus};
use crate::handlers::ApiError;
use crate::result_index::{
    ConcordanceOrder, ResultIndex, ResultIndexError, ResultOccurrence, SortScope, SortedIndex,
    WorkOrder,
};
use crate::revision::{AttemptPhase, ErrorCategory, RevisionId, WorkbenchId};
use crate::snapshot::{CompletedSnapshot, PatternDescriptor, PatternKey};
use crate::state::RequestStore;

/// Every row of a document page is decoded before the response size is checked.
const MAX_DOCUMENT_PAGE_ROWS: usize = 200;
const RETAINED_SORTS_PER_RUN: usize = 3;
const REVISION: RevisionId = RevisionId(1);
const INSPECTION_BYTES: usize = 1024 * 1024;
const PREVIEW_BYTES: usize = 4 * 1024 * 1024;
static VERSION: AtomicU64 = AtomicU64::new(1);

type Result<T> = std::result::Result<T, ApiError>;

fn expired() -> ApiError {
    ApiError::new(
        StatusCode::GONE,
        "This run has expired. Run the saved question again.".into(),
    )
}
fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, message.into().into())
}
fn unavailable(error: impl std::fmt::Display) -> ApiError {
    tracing::warn!(cause=%error,"question result access failed");
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "The results could not be read. Try again or run the question again.".into(),
    )
}
fn workbench(id: &str) -> Result<WorkbenchId> {
    let parsed = uuid::Uuid::parse_str(id).map_err(|_| expired())?;
    Ok(WorkbenchId::new(parsed.simple().to_string()))
}

pub(crate) fn routes() -> Router<RequestStore> {
    Router::new()
        .route("/runs", post(submit))
        .route("/runs/{id}", get(snapshot))
        .route("/runs/{id}/events", get(events))
        .route("/runs/{id}/cancel", post(cancel))
        .route("/runs/{id}/difference", get(difference::difference))
        .route("/runs/{id}/documents", get(documents))
        .route("/runs/{id}/sorted-documents", get(sorted_documents))
        .route("/runs/{id}/work-samples", get(work_samples))
        .route("/runs/{id}/work-results", get(work_results))
        .route("/runs/{id}/occurrence", get(occurrence))
        .route(
            "/runs/{id}/export",
            get(export::download).layer(tower_http::compression::CompressionLayer::new()),
        )
}

#[derive(Deserialize)]
struct Submission {
    source: String,
    dataset: String,
    #[serde(default, rename = "where")]
    condition: String,
    #[serde(default)]
    expected_analysis_identity: Option<String>,
    expected_vectors_blake3: Option<String>,
    overlaps: Option<String>,
    /// Publishes only this pattern of `source`.
    #[serde(default)]
    pattern: Option<String>,
    /// Admits only this corpus document; refused beside a `where` condition.
    #[serde(default)]
    document: Option<u64>,
}
async fn submit(
    State(store): State<RequestStore>,
    headers: axum::http::HeaderMap,
    body: std::result::Result<Json<Submission>, axum::extract::rejection::JsonRejection>,
) -> Result<Response> {
    let Json(body) = body.map_err(|_| {
        invalid("The run request could not be read. Check the pattern and document conditions.")
    })?;
    if body.source.len() > 1024 * 1024 {
        return Err(invalid(
            "The pattern is too large. Remove unused definitions and search again.",
        ));
    }
    let expected_vectors_blake3 = body
        .expected_vectors_blake3
        .as_deref()
        .map(blake3::Hash::from_hex)
        .transpose()
        .map_err(|_| invalid("The saved word-vector digest must contain 64 hexadecimal digits."))?;
    let overlaps = crate::snapshot::overlaps_of_form(body.overlaps.as_deref());
    if crate::snapshot::overlaps_value(overlaps) != body.overlaps.as_deref() {
        return Err(invalid("The overlap override must be keep or longest."));
    }
    let slot = store.corpora.resolve(Some(&body.dataset)).ok_or_else(|| {
        invalid("This corpus is not available on this server. Choose another corpus.")
    })?;
    slot.runtime.start_or_observe().await;
    let clause = body.condition;
    let scope = crate::search_scope::SearchScope::parse(Some(
        &json!({"clause":if clause.trim().is_empty(){None}else{Some(clause)},"document":body.document}).to_string(),
    ))
    .map_err(invalid)?;
    let cache_namespace = store.coordinators.cache_namespace(&headers);
    let id = uuid::Uuid::new_v4().simple().to_string();
    store
        .coordinators
        .accept_revision(
            WorkbenchId::new(&id),
            slot,
            RevisionRequest {
                source: body.source.into(),
                pattern: body.pattern.filter(|pattern| !pattern.is_empty()),
                retained: Some(30),
                run_options: crate::snapshot::RunOptions {
                    document_reach: true,
                    overlaps,
                    ..Default::default()
                },
                search_scope: scope,
                index_results: true,
                cache_namespace,
                expected_vectors_blake3,
                expected_analysis_identity: body
                    .expected_analysis_identity
                    .filter(|s| !s.is_empty()),
            },
        )
        .await
        .map_err(|error| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                match error {
                    crate::coordinator::AdmitError::RegistryFull => {
                        "This server is busy with other runs. Try again shortly.".into()
                    }
                    crate::coordinator::AdmitError::CorpusConflict => {
                        "This run belongs to another corpus. Search again.".into()
                    }
                },
            )
        })?;
    let mut response = Json(json!({"id":id})).into_response();
    if let Some(namespace) = cache_namespace {
        response.headers_mut().insert(
            axum::http::header::SET_COOKIE,
            format!("lingrep-results={namespace}; HttpOnly; SameSite=Strict; Max-Age=2592000")
                .parse()
                .expect("UUID cookies contain only ASCII header characters"),
        );
    }
    Ok(response)
}

/// The `phase` of a question run as the question page reads it.
#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum RunPhase {
    Running,
    Complete,
    Failed,
    Cancelled,
}

impl From<&AttemptPhase> for RunPhase {
    fn from(phase: &AttemptPhase) -> Self {
        match phase {
            AttemptPhase::Completed => Self::Complete,
            AttemptPhase::Cancelled(_) => Self::Cancelled,
            AttemptPhase::Failed(_) => Self::Failed,
            _ => Self::Running,
        }
    }
}

/// The cache, snapshot and outgoing event share the bytes charged to the preview.
#[derive(Clone, Serialize)]
#[serde(transparent)]
struct PreviewRow {
    #[serde(skip)]
    sequence: u64,
    json: Arc<RawValue>,
}

impl PreviewRow {
    fn encode(sequence: u64, row: &Value) -> serde_json::Result<Self> {
        Ok(Self {
            sequence,
            json: to_raw_value(row)?.into(),
        })
    }

    fn array_bytes(rows: &[Self]) -> usize {
        // Compact JSON includes both brackets and one comma between adjacent rows.
        2 + rows.len().saturating_sub(1)
            + rows.iter().map(|row| row.json.get().len()).sum::<usize>()
    }
}

#[derive(Serialize)]
struct RunSnapshot {
    id: String,
    phase: RunPhase,
    source: String,
    dataset: String,
    #[serde(rename = "where")]
    condition: String,
    counts: BTreeMap<String, u64>,
    rows: BTreeMap<String, Vec<PreviewRow>>,
    definitions: Vec<String>,
    received: u64,
    version: u64,
    error: Option<String>,
    error_code: Option<&'static str>,
    diagnostics: Vec<DiagnosticEnvelope>,
    notices: Vec<String>,
    contract_run: Option<Value>,
}

async fn view(store: &RequestStore, id: &str) -> Result<(WorkbenchId, CoordinatorView)> {
    let workbench = workbench(id)?;
    let view = store
        .coordinators
        .snapshot(&workbench)
        .await
        .ok_or_else(expired)?;
    if view
        .state
        .current_attempt()
        .is_none_or(|a| a.revision != REVISION)
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This run was replaced. Run the saved question again.".into(),
        ));
    }
    Ok((workbench, view))
}
fn check_evidence_corpus(ready: &ReadyCorpus, expected: &CorpusIdentity) -> Result<()> {
    if &ready.identity != expected {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The corpus for this run has changed. Run the question again.".into(),
        ));
    }
    Ok(())
}

fn run_pattern<'a>(snapshot: &'a CompletedSnapshot, name: &str) -> Result<&'a PatternDescriptor> {
    snapshot
        .patterns
        .iter()
        .find(|pattern| pattern.name == name)
        .ok_or_else(|| invalid("Choose a pattern from this run."))
}

async fn completed(
    store: &RequestStore,
    id: &str,
) -> Result<(Arc<CompletedSnapshot>, ReadyCorpus, Arc<ResultIndex>)> {
    let (workbench, view) = view(store, id).await?;
    if !matches!(
        view.state.current_attempt().map(|a| &a.phase),
        Some(AttemptPhase::Completed)
    ) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Let this run complete before browsing or exporting all its results.".into(),
        ));
    }
    let snapshot = store
        .coordinators
        .displayed_snapshot(&workbench, REVISION)
        .await
        .map_err(unavailable)?;
    let runtime = store
        .coordinators
        .bound_corpus(&workbench)
        .await
        .ok_or_else(expired)?;
    let ready = runtime.ready().await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The corpus is still preparing. Try again shortly.".into(),
        )
    })?;
    check_evidence_corpus(&ready, &snapshot.corpus_identity)?;
    let index = snapshot.result_index.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "Complete results are unavailable for this run. Run the question again.".into(),
        )
    })?;
    Ok((snapshot, ready, index))
}

type LivePreviewCache = HashMap<u64, PreviewRow>;

async fn project_run(
    store: &RequestStore,
    id: &str,
    view: &CoordinatorView,
) -> Result<RunSnapshot> {
    project_run_with_cache(store, id, view, None).await
}

async fn project_run_with_cache(
    store: &RequestStore,
    id: &str,
    view: &CoordinatorView,
    mut live_cache: Option<&mut LivePreviewCache>,
) -> Result<RunSnapshot> {
    let _permit = store.coordinators.acquire_reading_permit().await;
    let version = VERSION.fetch_add(1, Ordering::Relaxed);
    let workbench = workbench(id)?;
    let (key, runtime) = store
        .coordinators
        .bound_entry(&workbench)
        .await
        .ok_or_else(expired)?;
    let attempt = view.state.current_attempt().ok_or_else(expired)?;
    if attempt.revision != REVISION {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This run was replaced. Run the saved question again.".into(),
        ));
    }
    let snapshot = view
        .state
        .displayed_snapshot()
        .filter(|snapshot| snapshot.revision == attempt.revision);
    let live = view
        .live_summary
        .as_ref()
        .filter(|summary| summary.revision == attempt.revision);
    let evidence_identity = snapshot
        .map(|snapshot| &snapshot.corpus_identity)
        .or_else(|| live.map(|summary| &summary.corpus_identity));
    let current_ready = runtime.ready().await;
    if let (Some(ready), Some(expected)) = (&current_ready, evidence_identity) {
        check_evidence_corpus(ready, expected)?;
    }
    let mut counts = BTreeMap::new();
    let mut rows = BTreeMap::new();
    let mut preview_bytes = 0usize;
    let mut definitions = Vec::new();
    let mut condition = attempt.search_scope.clause().unwrap_or_default().to_owned();
    if let Some(snapshot) = snapshot {
        condition = snapshot
            .search_scope
            .clause()
            .unwrap_or_default()
            .to_owned();
        for pattern in &snapshot.patterns {
            definitions.push(pattern.name.clone());
            counts.insert(pattern.name.clone(), pattern.exact_total);
        }
        if let (Some(index), Some(ready)) = (&snapshot.result_index, &current_ready) {
            let mut decoder =
                SentenceProjection::new(ready, index.publication_attributes(), INSPECTION_BYTES)?;
            for pattern in &snapshot.patterns {
                let occurrences = index
                    .at_rank(pattern.key, 0, 30)
                    .await
                    .map_err(unavailable)?;
                let group: Vec<PreviewRow> = occurrences
                    .iter()
                    .zip(
                        project_occurrences_with_provenance(
                            &mut decoder,
                            &occurrences,
                            ProjectionCatalog::Completed(snapshot),
                            OccurrenceOutput::Matches,
                        )
                        .await?
                        .0,
                    )
                    .map(|(occurrence, row)| PreviewRow::encode(occurrence.sequence, &row))
                    .collect::<serde_json::Result<_>>()
                    .map_err(unavailable)?;
                preview_bytes = preview_bytes.saturating_add(PreviewRow::array_bytes(&group));
                if preview_bytes > PREVIEW_BYTES {
                    break;
                }
                rows.insert(pattern.name.clone(), group);
            }
        }
    } else if let Some(summary) = live {
        for pattern in summary.rows.iter() {
            definitions.push(pattern.name.to_string());
            counts.insert(pattern.name.to_string(), pattern.total);
        }
        if let Some(ready) = &current_ready {
            let preview = &summary.preview[..summary
                .preview
                .len()
                .min(lingrep_corpus::MAX_PROVENANCE_PAGE_SIZE)];
            let uncached: Vec<ResultOccurrence> = match live_cache.as_deref() {
                Some(cache) => preview
                    .iter()
                    .filter(|occ| !cache.contains_key(&occ.sequence))
                    .cloned()
                    .collect(),
                None => preview.to_vec(),
            };
            let mut projected = if uncached.is_empty() {
                Vec::new().into_iter()
            } else {
                project_occurrences(
                    ready,
                    &uncached,
                    ProjectionCatalog::Live {
                        patterns: &definitions,
                        captures: &summary.capture_catalog,
                    },
                    &summary.publication_attributes,
                    INSPECTION_BYTES,
                    OccurrenceOutput::Matches,
                )
                .await?
                .into_iter()
            };
            for occurrence in preview {
                let name = definitions
                    .get(occurrence.reference.pattern_key.index())
                    .cloned()
                    .unwrap_or_default();
                let cached = live_cache
                    .as_deref()
                    .and_then(|cache| cache.get(&occurrence.sequence));
                let row = if let Some(cached) = cached {
                    cached.clone()
                } else {
                    let projected = projected
                        .next()
                        .expect("every uncached preview occurrence was projected");
                    PreviewRow::encode(occurrence.sequence, &projected).map_err(unavailable)?
                };
                preview_bytes = preview_bytes
                    .saturating_add(PreviewRow::array_bytes(std::slice::from_ref(&row)));
                if preview_bytes > PREVIEW_BYTES {
                    break;
                }
                if cached.is_none()
                    && let Some(cache) = live_cache.as_deref_mut()
                {
                    cache.insert(row.sequence, row.clone());
                }
                rows.entry(name).or_insert_with(Vec::new).push(row);
            }
        }
    }
    let contract_run = evidence_identity
        .or_else(|| current_ready.as_ref().map(|ready| &ready.identity))
        .map(|identity| {
            let mut data = json!({
                "analysis_identity": identity.as_str(),
                "selection": QuerySelection {
                    document: attempt.search_scope.document(),
                    pattern: attempt.pattern.clone(),
                    raw_matches: false,..Default::default()
                },
            });
            if let Some(omissions) = snapshot.and_then(|s| s.oversized_omissions.as_ref()) {
                data["omitted_sentences"] = json!(omissions.count);
            }
            if let Some(overlaps) = crate::snapshot::overlaps_value(attempt.overlaps) {
                data["overlaps"] = json!(overlaps);
            }
            if let Some(vectors) = snapshot.and_then(|s| s.vectors_binding.as_ref()) {
                data["vectors_blake3"] = json!(vectors.digest.to_hex().as_str());
            }
            data
        });
    let diagnostics = if attempt
        .failure()
        .is_some_and(|failure| failure.category == ErrorCategory::Compile)
    {
        let source = attempt.source.clone();
        store
            .coordinators
            .pattern_task(move || {
                crate::patterns::compile_web_pattern(&source)
                    .err()
                    .map_or_default(|error| {
                        error.diagnostics.iter().map(diagnostic_record).collect()
                    })
            })
            .await
            .map_err(unavailable)?
    } else {
        Vec::new()
    };
    if definitions.is_empty()
        && attempt
            .failure()
            .is_some_and(|failure| failure.category == ErrorCategory::ResultLimit)
    {
        let source = attempt.source.clone();
        definitions = store
            .coordinators
            .pattern_task(move || catalog_definitions(&source))
            .await
            .map_err(unavailable)?;
    }
    Ok(RunSnapshot {
        id: id.into(),
        phase: RunPhase::from(&attempt.phase),
        source: attempt.source.to_string(),
        dataset: key.as_str().to_owned(),
        condition,
        received: counts.values().sum(),
        counts,
        rows,
        definitions,
        version,
        error: attempt.failure().map(|e| e.message.clone()),
        error_code: attempt.failure().and_then(|e| match e.category {
            ErrorCategory::VectorsChanged => Some("vectors_changed"),
            ErrorCategory::AnalysisChanged => Some("analysis_changed"),
            ErrorCategory::ResultLimit => Some("result_limit"),
            _ => None,
        }),
        diagnostics,
        notices: crate::revision_status::project_revision_status(Some(view))
            .notices
            .into_iter()
            .map(|notice| notice.text)
            .collect(),
        contract_run,
    })
}

fn diagnostic_record(diagnostic: &lingrep_core::fsm::Diagnostic) -> DiagnosticEnvelope {
    DiagnosticEnvelope::new(DiagnosticEvent::Diagnostic(DiagnosticData::catalog(
        diagnostic,
    )))
}

async fn snapshot(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
) -> Result<Json<RunSnapshot>> {
    let (_, view) = view(&store, &id).await?;
    Ok(Json(project_run(&store, &id, &view).await?))
}
async fn cancel(State(store): State<RequestStore>, Path(id): Path<String>) -> Result<Json<Value>> {
    let id = workbench(&id)?;
    let cancelled = store
        .coordinators
        .cancel(&id, REVISION)
        .await
        .map_err(|_| expired())?;
    Ok(Json(json!({"cancelled":cancelled})))
}

async fn events(State(store): State<RequestStore>, Path(id): Path<String>) -> Result<Response> {
    let (workbench, _) = view(&store, &id).await?;
    let receiver = store
        .coordinators
        .subscribe(&workbench)
        .await
        .ok_or_else(expired)?;
    let initial = EventLoop::Initial(Subscription {
        store,
        id,
        receiver,
        cache: LivePreviewCache::new(),
    });
    let stream = futures::stream::unfold(initial, |state| async move {
        let (update, next) = state.next().await?;
        let event = Event::default()
            .event("update")
            .data(serde_json::to_string(&update).expect("question updates serialize"));
        Some((Ok::<_, Infallible>(event), next))
    });
    Ok(Sse::new(stream)
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response())
}

struct Subscription {
    store: RequestStore,
    id: String,
    receiver: tokio::sync::watch::Receiver<CoordinatorView>,
    cache: LivePreviewCache,
}

/// The state between two `update` events of a question-run stream.
enum EventLoop {
    /// Projects the current view without waiting for it to change.
    Initial(Subscription),
    /// Projects the next changed view as a patch against `prior`, or as a
    /// reset when no snapshot was projected yet.
    Streaming {
        subscription: Subscription,
        prior: Option<Box<RunSnapshot>>,
    },
    Finished,
}

impl EventLoop {
    async fn next(self) -> Option<(RunUpdate, Self)> {
        let (mut subscription, prior) = match self {
            Self::Finished => return None,
            Self::Initial(subscription) => (subscription, None),
            Self::Streaming {
                mut subscription,
                prior,
            } => {
                subscription.receiver.changed().await.ok()?;
                (subscription, prior)
            }
        };
        let view = subscription.receiver.borrow_and_update().clone();
        let projected = project_run_with_cache(
            &subscription.store,
            &subscription.id,
            &view,
            Some(&mut subscription.cache),
        )
        .await;
        Some(match projected {
            Ok(snapshot) => {
                let update = run_update::delta(prior.as_deref(), &snapshot);
                let next = if snapshot.phase == RunPhase::Running {
                    Self::Streaming {
                        subscription,
                        prior: Some(Box::new(snapshot)),
                    }
                } else {
                    Self::Finished
                };
                (update, next)
            }
            Err(error) => {
                let id = subscription.id.clone();
                let version = VERSION.fetch_add(1, Ordering::Relaxed);
                if search_continues(&view) {
                    (
                        RunUpdate::counts(id, run_counts(&view), version),
                        Self::Streaming {
                            subscription,
                            prior,
                        },
                    )
                } else {
                    (
                        RunUpdate::failed(id, error.message().to_owned(), version),
                        Self::Finished,
                    )
                }
            }
        })
    }
}

fn run_counts(view: &CoordinatorView) -> BTreeMap<String, u64> {
    let published = view
        .state
        .displayed_snapshot()
        .filter(|snapshot| snapshot.revision == REVISION);
    if let Some(snapshot) = published {
        return snapshot
            .patterns
            .iter()
            .map(|pattern| (pattern.name.clone(), pattern.exact_total))
            .collect();
    }
    view.live_summary
        .iter()
        .flat_map(|summary| summary.rows.iter())
        .map(|pattern| (pattern.name.to_string(), pattern.total))
        .collect()
}

fn search_continues(view: &CoordinatorView) -> bool {
    !view.state.is_terminal()
        && view
            .state
            .current_attempt()
            .is_some_and(|attempt| attempt.revision == REVISION)
}

#[derive(Deserialize)]
struct OccurrenceQuery {
    pattern: String,
    sentence: u64,
    /// JSON array of the occurrence's roles, as frequency lines list them.
    roles: String,
    analysis: String,
    fingerprint: String,
}

/// Finds the occurrence a frequency line names: the completed run's match of
/// `pattern` in corpus sentence `sentence` with exactly `roles`. The run must
/// read the same corpus analysis and compile the same catalog as the table
/// the line came from.
async fn occurrence(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
    query: std::result::Result<Query<OccurrenceQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Value>> {
    let Query(query) = query.map_err(|_| invalid("The occurrence address could not be read."))?;
    let roles: Vec<crate::occurrence::Role> = serde_json::from_str(&query.roles)
        .map_err(|_| invalid("The occurrence address could not be read."))?;
    let _permit = store.coordinators.acquire_reading_permit().await;
    let (snapshot, ready, index) = completed(&store, &id).await?;
    if ready.identity.as_str() != query.analysis {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This corpus analysis differs from the one the frequency table counts. The occurrence cannot be located.".into(),
        ));
    }
    let source = snapshot.source.clone();
    let fingerprint = store
        .coordinators
        .pattern_task(move || crate::patterns::web_catalog_fingerprint(&source))
        .await
        .map_err(unavailable)?;
    if fingerprint != query.fingerprint {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "This run's catalog differs from the one the frequency table counts. The occurrence cannot be located.".into(),
        ));
    }
    let key = run_pattern(&snapshot, &query.pattern)?.key;
    let found = index
        .sentence_occurrences(key, query.sentence)
        .await
        .map_err(unavailable)?
        .into_iter()
        .find(|row| {
            let captures = row.reference.captures.iter().filter_map(|capture| {
                let descriptor = snapshot.capture_catalog.get(capture.capture_key.index())?;
                Some((descriptor.name.as_str(), capture.span.clone()))
            });
            crate::occurrence::roles(captures, &row.reference.graph_bindings) == roles
        })
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "This run has no occurrence in that sentence with the same words in the same roles.".into(),
            )
        })?;
    Ok(Json(
        json!({"document":found.document_ordinal,"sequence":found.sequence}),
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReaderProjection {
    Match,
    Neighbors,
}

#[derive(Default, Deserialize)]
struct PageQuery {
    reader: Option<ReaderProjection>,
    pattern: String,
    document: Option<u64>,
    after: Option<i64>,
    limit: Option<usize>,
    documents_offset: Option<u64>,
    q: Option<String>,
    continuous: Option<u8>,
}
#[derive(Clone, Serialize)]
struct Document {
    ordinal: u64,
    title: String,
    author: String,
    matches: u64,
}

impl Document {
    fn matches_filter(&self, lowercase_query: &str) -> bool {
        format!("{}\n{}", self.title, self.author)
            .to_lowercase()
            .contains(lowercase_query)
    }
}

struct Inventory {
    documents: Vec<Document>,
    total: u64,
    offset: u64,
    selected: Option<Document>,
    position: Option<u64>,
    previous: Option<u64>,
    next: Option<u64>,
}

async fn document_inventory(
    index: &ResultIndex,
    ready: &ReadyCorpus,
    pattern: PatternKey,
    selected: Option<u64>,
    offset: Option<u64>,
    q: &str,
) -> Result<Inventory> {
    if q.is_empty() {
        return document_inventory_unfiltered(index, ready, pattern, selected, offset).await;
    }
    document_inventory_filtered(index, ready, pattern, selected, offset, q).await
}

/// Indexed path when no title/author substring filter is active: resolves the
/// selected document's rank and neighbors via SQLite indexes and fetches
/// provenance only for the single displayed 100-document page (plus the
/// selected document if off-page).
async fn document_inventory_unfiltered(
    index: &ResultIndex,
    ready: &ReadyCorpus,
    pattern: PatternKey,
    selected: Option<u64>,
    offset: Option<u64>,
) -> Result<Inventory> {
    let total = index.document_count(pattern).await.map_err(unavailable)?;
    let selected_row = match selected {
        Some(document) => index
            .document_entry(pattern, document)
            .await
            .map_err(unavailable)?,
        None => None,
    };
    let (position, previous, next) = match &selected_row {
        Some(row) => {
            let (position, previous, next) = index
                .document_neighbors(pattern, row.first_sequence)
                .await
                .map_err(unavailable)?;
            (Some(position), previous, next)
        }
        None => (None, None, None),
    };
    let resolved = offset
        .unwrap_or_else(|| position.unwrap_or(0) / 100 * 100)
        .min(total.saturating_sub(1) / 100 * 100);
    let page = if total == 0 {
        Vec::new()
    } else {
        index
            .documents_at(pattern, resolved, 100)
            .await
            .map_err(unavailable)?
    };
    let mut sentences: Vec<u64> = page.iter().map(|d| d.first_sentence).collect();
    let extra_selected = selected_row
        .as_ref()
        .filter(|sel| !page.iter().any(|document| document.ordinal == sel.ordinal));
    if let Some(sel) = extra_selected {
        sentences.push(sel.first_sentence);
    }
    let origins = if sentences.is_empty() {
        Vec::new()
    } else {
        provenance(ready, &sentences).await?
    };
    let mut found = None;
    let mut documents = Vec::with_capacity(page.len());
    for (document, origin) in page.iter().zip(origins.iter()) {
        let item =
            DocumentMetadata::new(origin.as_ref()).document(document.ordinal, document.matches);
        if Some(document.ordinal) == selected {
            found = Some(item.clone());
        }
        documents.push(item);
    }
    if found.is_none()
        && let Some(sel) = extra_selected
    {
        found = Some(
            DocumentMetadata::new(origins.last().and_then(Option::as_ref))
                .document(sel.ordinal, sel.matches),
        );
    }
    Ok(Inventory {
        documents,
        total,
        offset: resolved,
        selected: found,
        position,
        previous,
        next,
    })
}

/// Single-pass filtered document inventory with strictly bounded O(1) memory
/// (at most 200 [`Document`] entries retained regardless of corpus size).
async fn document_inventory_filtered(
    index: &ResultIndex,
    ready: &ReadyCorpus,
    pattern: PatternKey,
    selected: Option<u64>,
    offset: Option<u64>,
    q: &str,
) -> Result<Inventory> {
    let query = q.to_lowercase();
    let mut after = None;
    let mut total = 0u64;
    let mut found = None;
    let mut position = None;
    let mut previous = None;
    let mut next = None;
    let mut prior = None;

    // Bounded page buffers (at most 200 items retained across the single pass):
    // - When `offset` is `Some(desired)`: retain `window` (`desired..desired+100`)
    //   and `last_page` (the final aligned 100-item page if `desired` clamps).
    // - When `offset` is `None`: retain `first_page` (`0..100`) for the fallback
    //   when `selected` is absent, and `current_page`/`selected_page` for the
    //   aligned 100-item page containing `selected`.
    let mut primary_page = Vec::with_capacity(100);
    let mut secondary_page = Vec::with_capacity(100);
    let mut selected_page_locked = false;

    loop {
        let batch = index
            .document_batch(pattern, after)
            .await
            .map_err(unavailable)?;
        let Some(last) = batch.last() else { break };
        after = Some(last.first_sequence);
        let origins = provenance(
            ready,
            &batch.iter().map(|d| d.first_sentence).collect::<Vec<_>>(),
        )
        .await?;
        for (document, origin) in batch.iter().zip(origins) {
            let item =
                DocumentMetadata::new(origin.as_ref()).document(document.ordinal, document.matches);
            if !item.matches_filter(&query) {
                continue;
            }
            let is_selected = Some(document.ordinal) == selected;
            if is_selected {
                found = Some(item.clone());
                position = Some(total);
                previous = prior;
            } else if found.is_some() && next.is_none() {
                next = Some(document.ordinal);
            }
            if let Some(desired) = offset {
                if total >= desired && primary_page.len() < 100 {
                    primary_page.push(item.clone());
                }
                if total.is_multiple_of(100) {
                    secondary_page.clear();
                }
                secondary_page.push(item);
            } else {
                if total < 100 {
                    primary_page.push(item.clone());
                }
                if !selected_page_locked {
                    if total.is_multiple_of(100) {
                        secondary_page.clear();
                    }
                    secondary_page.push(item);
                    if is_selected {
                        selected_page_locked = true;
                    }
                } else if secondary_page.len() < 100 {
                    secondary_page.push(item);
                }
            }
            total += 1;
            prior = Some(document.ordinal);
        }
    }
    let resolved = offset
        .unwrap_or_else(|| position.unwrap_or(0) / 100 * 100)
        .min(total.saturating_sub(1) / 100 * 100);
    let documents = match offset {
        Some(desired) if resolved == desired => primary_page,
        Some(_) => secondary_page,
        None if found.is_some() => secondary_page,
        None => primary_page,
    };
    Ok(Inventory {
        documents,
        total,
        offset: resolved,
        selected: found,
        position,
        previous,
        next,
    })
}

async fn documents(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
    query: std::result::Result<Query<PageQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Value>> {
    let Query(query) = query.map_err(|_| {
        invalid("The results address could not be read. Choose a pattern or document again.")
    })?;
    if query.q.as_ref().is_some_and(|q| q.len() > 256) {
        return Err(invalid(
            "The document condition is too long. Use a shorter title or author.",
        ));
    }
    let _permit = store.coordinators.acquire_reading_permit().await;
    let (snapshot, ready, index) = completed(&store, &id).await?;
    let descriptor = run_pattern(&snapshot, &query.pattern)?;
    let key = descriptor.key;
    let continuous = query.continuous == Some(1);
    let scoped = if continuous { None } else { query.document };
    let mut after = query.after.unwrap_or(-1);
    let limit = query.limit.unwrap_or(20).clamp(1, MAX_DOCUMENT_PAGE_ROWS);
    let filter_q = query.q.as_deref().unwrap_or_default();
    if let Some(reader) = query.reader {
        let Some(document) = scoped else {
            return Err(invalid("Choose a document to read."));
        };
        if !filter_q.is_empty() || query.documents_offset.is_some() || after < -1 {
            return Err(invalid("Reader links use the unfiltered document order."));
        }
        let (previous, next) = index
            .adjacent_documents(key, document)
            .await
            .map_err(unavailable)?;
        let rows = match reader {
            ReaderProjection::Neighbors => Vec::new(),
            ReaderProjection::Match => {
                let occurrences = index
                    .scan_after(key, scoped, after, 1)
                    .await
                    .map_err(unavailable)?;
                project_occurrences(
                    &ready,
                    &occurrences,
                    ProjectionCatalog::Completed(&snapshot),
                    index.publication_attributes(),
                    INSPECTION_BYTES,
                    OccurrenceOutput::DocumentPage,
                )
                .await?
            }
        };
        let mut response = json!({
            "document":document, "previous_document":previous, "next_document":next
        });
        response["rows"] = Value::Array(rows);
        return Ok(Json(response));
    }
    if continuous
        && let Some(selected_doc) = query.document
        && after < 0
        && let Some(entry) = index
            .document_entry(key, selected_doc)
            .await
            .map_err(unavailable)?
    {
        let admitted = if filter_q.is_empty() {
            true
        } else {
            let origins = provenance(&ready, &[entry.first_sentence]).await?;
            DocumentMetadata::new(origins[0].as_ref())
                .document(entry.ordinal, entry.matches)
                .matches_filter(&filter_q.to_lowercase())
        };
        if admitted {
            after = entry.first_sequence as i64 - 1;
        }
    }
    let page = index
        .completed_page(descriptor, scoped, after, limit)
        .await
        .map_err(unavailable)?;
    let document = page
        .rows
        .first()
        .map(|row| row.document_ordinal)
        .or(query.document);
    let inventory = document_inventory(
        &index,
        &ready,
        key,
        document,
        query.documents_offset,
        filter_q,
    )
    .await?;
    let (rows, origins_by_sentence) = project_occurrences_with_provenance(
        &mut SentenceProjection::new(&ready, index.publication_attributes(), INSPECTION_BYTES)?,
        &page.rows,
        ProjectionCatalog::Completed(&snapshot),
        OccurrenceOutput::DocumentPage,
    )
    .await?;
    let mut landmark_rows = Vec::new();
    let mut seen = HashSet::new();
    for row in &page.rows {
        if seen.insert(row.document_ordinal) {
            landmark_rows.push((row.document_ordinal, row.reference.sentence_index));
        }
    }
    let landmark_docs: Vec<u64> = landmark_rows.iter().map(|&(doc, _)| doc).collect();
    let landmark_counts = index
        .document_matches(key, &landmark_docs)
        .await
        .map_err(unavailable)?;
    let mut landmarks = Vec::with_capacity(landmark_rows.len());
    for (doc, sentence) in landmark_rows {
        let count = landmark_counts.get(&doc).copied().unwrap_or(0);
        let origin = origins_by_sentence.get(&sentence).and_then(Option::as_ref);
        landmarks.push(DocumentMetadata::new(origin).document(doc, count));
    }
    let mut response = json!({
        "landmarks": landmarks,
        "after": after,
        "start": page.start,
        "matches_total": page.matches_total,
        "previous": page.previous,
        "next": page.next,
        "document": document,
        "documents": inventory.documents,
        "documents_total": inventory.total,
        "documents_offset": inventory.offset,
        "selected": inventory.selected,
        "position": inventory.position,
        "previous_document": inventory.previous,
        "next_document": inventory.next,
    });
    response["rows"] = Value::Array(rows);
    Ok(Json(response))
}

#[derive(Deserialize)]
struct SortQuery {
    #[serde(default)]
    q: String,
    pattern: String,
    document: Option<u64>,
    order: ConcordanceOrder,
    start: Option<u64>,
    limit: Option<usize>,
}

fn sort_error(error: ResultIndexError) -> ApiError {
    match error {
        ResultIndexError::BudgetExceeded => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "These results exceed the space available for sorting. Narrow the pattern or document conditions, or sort one document.".into(),
        ),
        ResultIndexError::ServerBudgetExceeded => ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            error.to_string().into(),
        ),
        other => unavailable(other),
    }
}

async fn build_sorted_index(
    store: &RequestStore,
    ready: &ReadyCorpus,
    index: &ResultIndex,
    scope: SortScope,
    reservation: IndexReservation,
) -> Result<SortedIndex> {
    let mut sorted = SortedIndex::open(scope.clone(), reservation)
        .await
        .map_err(sort_error)?;
    let schema = ready.artifact.token_schema().map_err(unavailable)?;
    let attributes: Vec<_> = schema
        .keys()
        .iter()
        .filter(|key| matches!(key.as_str(), "text" | "surface"))
        .cloned()
        .collect();
    let mut decoder = SentenceProjection::new(ready, &attributes, INSPECTION_BYTES)?;
    let mut after = -1;
    loop {
        let batch = index
            .scan_batch(scope.pattern, scope.document, after)
            .await
            .map_err(sort_error)?;
        let Some(last) = batch.last() else { break };
        after = last.sequence as i64;
        let permit = store.coordinators.acquire_reading_permit().await;
        let filter = scope.filter.clone();
        let (next_decoder, keys) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let decoded =
                decoder.decode(projection::sentence_ordinals(&batch), |words, _| words)?;
            let collator = icu_collator::Collator::try_new(
                icu_locale::locale!("ja").into(),
                Default::default(),
            )
            .map_err(|error| error.to_string())?;
            let mut keys = Vec::with_capacity(batch.len());
            for row in batch {
                let sentence = decoded
                    .get(&row.reference.sentence_index)
                    .ok_or("missing indexed sentence")?;
                let span = row.reference.span;
                if !filter.is_empty()
                    && !lingrep_core::token_match::display_text(
                        sentence,
                        span.start.saturating_sub(24)
                            ..span.end.saturating_add(24).min(sentence.len()),
                    )
                    .contains(&filter)
                {
                    continue;
                }
                let mut key = Vec::new();
                if scope.order != ConcordanceOrder::Original {
                    let text = concordance_sort_text(sentence, span, scope.order)?;
                    let Ok(()) = collator.write_sort_key_to(&text, &mut key);
                }
                keys.push((row.sequence, key));
            }
            Ok::<_, String>((decoder, keys))
        })
        .await
        .map_err(unavailable)?
        .map_err(unavailable)?;
        decoder = next_decoder;
        if !keys.is_empty() {
            sorted.append(&keys).await.map_err(sort_error)?;
        }
    }
    sorted.finish().await.map_err(sort_error)?;
    Ok(sorted)
}

fn concordance_sort_text(
    sentence: &BoundTokenSentence,
    span: std::ops::Range<usize>,
    order: ConcordanceOrder,
) -> std::result::Result<String, String> {
    use lingrep_core::token_match::{display_space_before, display_surface, display_text};
    if span.start >= span.end || span.end > sentence.len() {
        return Err("an indexed concordance span is outside its sentence".into());
    }
    Ok(match order {
        ConcordanceOrder::Original => String::new(),
        ConcordanceOrder::Matched => display_text(sentence, span),
        ConcordanceOrder::Right => display_text(
            sentence,
            span.end..span.end.saturating_add(24).min(sentence.len()),
        ),
        ConcordanceOrder::Left => {
            let mut text = String::new();
            for (offset, index) in (span.start.saturating_sub(24)..span.start)
                .rev()
                .enumerate()
            {
                if offset != 0 && display_space_before(sentence, index) {
                    text.push(' ');
                }
                text.push_str(display_surface(sentence, index).unwrap_or_default());
            }
            text
        }
    })
}

async fn selection(
    store: &RequestStore,
    ready: &ReadyCorpus,
    index: &ResultIndex,
    snapshot: &CompletedSnapshot,
    query: &SortQuery,
) -> Result<SortedIndex> {
    if query.q.len() > 4096 {
        return Err(invalid("Use a shorter concordance filter."));
    }
    let pattern = run_pattern(snapshot, &query.pattern)?.key;
    let scope = SortScope {
        filter: query.q.clone(),
        pattern,
        document: query.document,
        order: query.order,
    };

    let mut sorts = index.sorted.lock().await;
    let hit = sorts.iter().position(|existing| existing.scope == scope);
    let sorted = if let Some(hit) = hit.and_then(|hit| sorts.remove(hit)) {
        hit
    } else {
        let reservation = loop {
            if let Some(reservation) = store.coordinators.try_reserve_index_storage() {
                break reservation;
            }
            if sorts.pop_front().is_none() {
                break store
                    .coordinators
                    .reserve_index_storage()
                    .await
                    .map_err(sort_error)?;
            }
        };
        build_sorted_index(store, ready, index, scope, reservation).await?
    };
    Ok(sorted)
}

async fn sorted_documents(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
    query: std::result::Result<Query<SortQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Value>> {
    let Query(query) = query.map_err(|_| invalid("Choose a supported concordance sort order."))?;
    let (snapshot, ready, index) = completed(&store, &id).await?;
    let mut sorted = selection(&store, &ready, &index, &snapshot, &query).await?;
    let page = sorted
        .page(
            &index,
            query.start.unwrap_or_default(),
            query.limit.unwrap_or(20).clamp(1, MAX_DOCUMENT_PAGE_ROWS),
        )
        .await
        .map_err(sort_error)?;
    {
        let mut sorts = index.sorted.lock().await;
        if sorts.len() == RETAINED_SORTS_PER_RUN {
            sorts.pop_front();
        }
        sorts.push_back(sorted);
    }
    let _permit = store.coordinators.acquire_reading_permit().await;
    let rows = project_occurrences(
        &ready,
        &page.rows,
        ProjectionCatalog::Completed(&snapshot),
        index.publication_attributes(),
        INSPECTION_BYTES,
        OccurrenceOutput::DocumentPage,
    )
    .await?;
    let mut response = json!({
        "after": page.start,
        "start": page.start,
        "matches_total": page.matches_total,
        "previous": page.previous,
        "next": page.next,
        "document": query.document,
    });
    response["rows"] = Value::Array(rows);
    Ok(Json(response))
}

#[derive(Deserialize)]
struct WorkSampleQuery {
    order: Option<WorkOrder>,
    pattern: String,
    per_work: Option<usize>,
    document: Option<u64>,
    offset: Option<u64>,
    after: Option<i64>,
}

struct WorkInfo {
    matches: u64,
    tokens: Option<u64>,
    next: Option<u64>,
}

fn work_dispersion(
    snapshot: &CompletedSnapshot,
    pattern: PatternKey,
    document: Option<u64>,
) -> Option<Value> {
    if document.is_some() {
        return None;
    }
    let summary = snapshot.documents.as_ref()?;
    let reach = summary.reach(pattern)?;
    Some(
        json!({"scanned":summary.documents_scanned, "bins":reach.distribution, "max":reach.top_counts.first()}),
    )
}

enum WorkWindow {
    Samples(usize),
    Matches(usize),
}

async fn ordered_works(
    ready: &ReadyCorpus,
    snapshot: &CompletedSnapshot,
    index: &ResultIndex,
    pattern: PatternKey,
    order: WorkOrder,
    start: u64,
    window: WorkWindow,
) -> Result<Json<Value>> {
    let total = index.document_count(pattern).await.map_err(unavailable)?;
    let (limit, per_work, units) = match window {
        WorkWindow::Samples(n) => (WORKS_PER_PAGE, Some(n), total),
        WorkWindow::Matches(n) => (n, None, snapshot.patterns[pattern.index()].exact_total),
    };
    let works = index
        .ranked_works(pattern, order, start, limit, per_work)
        .await
        .map_err(unavailable)?;
    let mut rows = Vec::new();
    let mut pages = HashMap::new();
    for work in works {
        let next = work
            .rows
            .last()
            .filter(|_| work.matches > work.rows.len() as u64)
            .map(|row| row.sequence);
        pages.insert(
            work.document,
            WorkInfo {
                matches: work.matches,
                tokens: Some(work.tokens),
                next,
            },
        );
        rows.extend(work.rows);
    }
    let groups =
        project_work_groups(ready, snapshot, index, &rows, pages, per_work.is_some()).await?;
    let end = start.saturating_add(limit as u64);
    let cursor = |offset: u64| offset as i64 - i64::from(per_work.is_none());
    let mut response = json!({
        "total": total, "start":start, "dispersion":work_dispersion(snapshot,pattern,None),
        "next":(end<units).then(||cursor(end)),
        "previous":(start>0).then(||cursor(start.saturating_sub(limit as u64)))
    });
    response["groups"] = Value::Array(groups);
    Ok(Json(response))
}

const WORKS_PER_PAGE: usize = 5;

async fn work_samples(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
    query: std::result::Result<Query<WorkSampleQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Value>> {
    const MAX_PER_WORK: usize = 3;

    let Query(query) =
        query.map_err(|_| invalid("Choose a valid position in the work samples."))?;
    let after = query.after.unwrap_or(-1);
    let offset = query.offset.unwrap_or(0);
    let per_work = query
        .per_work
        .unwrap_or(MAX_PER_WORK)
        .clamp(1, MAX_PER_WORK);
    if after < -1
        || after >= 0 && query.document.is_none()
        || offset > i64::MAX as u64
        || query
            .document
            .is_some_and(|ordinal| ordinal > i64::MAX as u64)
    {
        return Err(invalid("Choose a valid position in the work samples."));
    }
    let _permit = store.coordinators.acquire_reading_permit().await;
    let (snapshot, ready, index) = completed(&store, &id).await?;
    let pattern = run_pattern(&snapshot, &query.pattern)?.key;
    let Some(document) = query.document else {
        return ordered_works(
            &ready,
            &snapshot,
            &index,
            pattern,
            query.order.unwrap_or(WorkOrder::Corpus),
            offset,
            WorkWindow::Samples(per_work),
        )
        .await;
    };
    let page = index
        .page(pattern, Some(document), after, per_work)
        .await
        .map_err(unavailable)?;
    let pages = HashMap::from([(
        document,
        WorkInfo {
            matches: page.matches_total,
            tokens: None,
            next: page.next,
        },
    )]);
    let groups = project_work_groups(&ready, &snapshot, &index, &page.rows, pages, true).await?;
    let mut response = json!({"total":null, "next":null,"dispersion":null});
    response["groups"] = Value::Array(groups);
    Ok(Json(response))
}

#[derive(Deserialize)]
struct WorkResultsQuery {
    order: Option<WorkOrder>,
    pattern: String,
    document: Option<u64>,
    after: Option<i64>,
    limit: Option<usize>,
}

async fn work_results(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
    query: std::result::Result<Query<WorkResultsQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Value>> {
    let Query(query) =
        query.map_err(|_| invalid("Choose a valid position in the work results."))?;
    let after = query.after.unwrap_or(-1);
    if after < -1
        || query
            .document
            .is_some_and(|document| document > i64::MAX as u64)
    {
        return Err(invalid("Choose a valid position in the work results."));
    }
    let limit = query.limit.unwrap_or(80).clamp(1, MAX_DOCUMENT_PAGE_ROWS);
    let _permit = store.coordinators.acquire_reading_permit().await;
    let (snapshot, ready, index) = completed(&store, &id).await?;
    let descriptor = run_pattern(&snapshot, &query.pattern)?;
    let pattern = descriptor.key;
    if let Some(order) = query.order
        && query.document.is_none()
    {
        return ordered_works(
            &ready,
            &snapshot,
            &index,
            pattern,
            order,
            after.saturating_add(1) as u64,
            WorkWindow::Matches(limit),
        )
        .await;
    }
    let page = index
        .completed_page(descriptor, query.document, after, limit)
        .await
        .map_err(unavailable)?;
    let total = if query.document.is_some() {
        u64::from(page.matches_total > 0)
    } else {
        index.document_count(pattern).await.map_err(unavailable)?
    };
    let mut documents: Vec<_> = page.rows.iter().map(|row| row.document_ordinal).collect();
    documents.dedup();
    let counts = index
        .document_matches(pattern, &documents)
        .await
        .map_err(unavailable)?;
    let groups = project_work_groups(
        &ready,
        &snapshot,
        &index,
        &page.rows,
        counts
            .into_iter()
            .map(|(id, matches)| {
                (
                    id,
                    WorkInfo {
                        matches,
                        tokens: None,
                        next: None,
                    },
                )
            })
            .collect(),
        false,
    )
    .await?;
    let mut response = json!({
        "total":total,
        "start":page.start,
        "next":page.next,
        "previous":page.previous,
        "dispersion":work_dispersion(&snapshot, pattern, query.document)
    });
    response["groups"] = Value::Array(groups);
    Ok(Json(response))
}

async fn project_work_groups(
    ready: &ReadyCorpus,
    snapshot: &CompletedSnapshot,
    index: &ResultIndex,
    occurrences: &[ResultOccurrence],
    pages: HashMap<u64, WorkInfo>,
    samples: bool,
) -> Result<Vec<Value>> {
    let projection = if samples {
        OccurrenceOutput::WorkSamples
    } else {
        OccurrenceOutput::WorkResults
    };
    let (projected, origins_by_sentence) = project_occurrences_with_provenance(
        &mut SentenceProjection::new(ready, index.publication_attributes(), INSPECTION_BYTES)?,
        occurrences,
        ProjectionCatalog::Completed(snapshot),
        projection,
    )
    .await?;
    let mut rows = projected.into_iter();
    let mut groups = Vec::new();
    for chunk in occurrences.chunk_by(|a, b| a.document_ordinal == b.document_ordinal) {
        let first = &chunk[0];
        let ordinal = first.document_ordinal;
        let origin = origins_by_sentence
            .get(&first.reference.sentence_index)
            .and_then(Option::as_ref);
        let metadata = DocumentMetadata::new(origin);
        let work = pages
            .get(&ordinal)
            .ok_or_else(|| unavailable("result index has no count for a represented work"))?;
        let mut group = json!({
            "document":metadata.document(ordinal, work.matches),
            "edition":metadata.field("orthographic_style"),
        });
        if let Some(tokens) = work.tokens {
            group["tokens"] = json!(tokens);
        }
        if samples {
            group["next"] = json!(work.next);
        }
        group["rows"] = Value::Array(rows.by_ref().take(chunk.len()).collect());
        groups.push(group);
    }
    Ok(groups)
}

/// The published definition names of `source` in catalog order, or none when
/// it does not compile.
fn catalog_definitions(source: &str) -> Vec<String> {
    crate::patterns::compile_web_pattern(source).map_or_default(|compiled| {
        compiled
            .matcher
            .published_names()
            .map(str::to_owned)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn compile_diagnostics_serialize_as_diagnostic_v1_records() {
        let lines = |source: &str| {
            crate::patterns::compile_web_pattern(source)
                .err()
                .unwrap()
                .diagnostics
                .iter()
                .map(|diagnostic| {
                    serde_json::to_string(&super::diagnostic_record(diagnostic)).unwrap()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lines("p := [text=a].\np := [text=b].\n"),
            [
                r#"{"schema":"lingrep.diagnostic/v1","type":"diagnostic","data":{"run_id":null,"observed_input_digest":null,"stage":"catalog","severity":"error","code":"DuplicateDefinition","message":"duplicate definition p","location":{"source_name":"lingrep-web.lx","source_span":{"start":15,"end":29},"line":2,"column":1,"corpus_sentence_ordinal":null,"token_index":null},"related_locations":[{"message":"first definition is here","location":{"source_name":"lingrep-web.lx","source_span":{"start":0,"end":14},"line":1,"column":1,"corpus_sentence_ordinal":null,"token_index":null}}]}}"#
            ]
        );
        assert_eq!(
            lines("p := [text=a"),
            [
                r#"{"schema":"lingrep.diagnostic/v1","type":"diagnostic","data":{"run_id":null,"observed_input_digest":null,"stage":"catalog","severity":"error","code":"Syntax","message":"invalid lingrep patterns syntax","location":{"source_name":"lingrep-web.lx","source_span":{"start":0,"end":12},"line":1,"column":1,"corpus_sentence_ordinal":null,"token_index":null}}}"#
            ]
        );
    }

    #[test]
    fn an_overflowed_run_lists_its_catalog_definitions_in_catalog_order() {
        let source =
            "key: [upos]\npos := [].\nkey: [lemma]\nnouns := [upos=NOUN].\nverbs := [upos=VERB].\n";
        assert_eq!(
            super::catalog_definitions(source),
            ["pos", "nouns", "verbs"]
        );
        assert!(super::catalog_definitions("npv := [upos=VERB").is_empty());
    }

    #[tokio::test]
    async fn previews_require_the_corpus_that_produced_the_occurrences() {
        use super::*;
        use crate::coordinator::{LivePatternTotal, LiveSummary};
        use crate::corpus_runtime::{CorpusRuntime, test_ready_corpus};
        use crate::revision::{CacheReadinessView, CoordinatorEvent, RevisionCoordinatorState};
        use crate::server_context::ServerContext;
        use lingrep_core::token_match::TokenInfo;
        use lingrep_corpus::CorpusArtifact;

        let (_directory, fixture) =
            test_ready_corpus(vec![vec![TokenInfo::default().with_orth("猫")]]);
        let artifact = CorpusArtifact::open(fixture.artifact.directory()).unwrap();
        let runtime = Arc::new(CorpusRuntime::from_ready(
            fixture.identity.clone(),
            artifact,
            Arc::new(ServerContext::with_dictionary(None).unwrap()),
        ));
        let store = RequestStore::with_runtime(RequestStore::default().config, runtime);
        let id = uuid::Uuid::new_v4().simple().to_string();
        let workbench = WorkbenchId::new(id.clone());
        let source: Arc<str> = Arc::from("p := [].");
        store
            .coordinators
            .accept_revision(
                workbench.clone(),
                store.corpora.resolve(None).unwrap(),
                RevisionRequest {
                    source: source.clone(),
                    index_results: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut events = store.coordinators.subscribe(&workbench).await.unwrap();
        let completed_view = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            events.wait_for(|view| view.state.is_terminal()),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        let mut completed = completed_view.state.displayed_snapshot().unwrap().clone();
        let matching = project_run(&store, &id, &completed_view)
            .await
            .map_err(|error| error.message().to_owned())
            .unwrap();
        assert!(!matching.rows["p"].is_empty());

        let replaced_identity = CorpusIdentity::new("previous-corpus");
        let mut state = RevisionCoordinatorState::default();
        assert!(state.accept(
            REVISION,
            source,
            CacheReadinessView::Ready,
            Default::default()
        ));
        assert!(state.mark_running(REVISION));
        let mut view = CoordinatorView {
            state,
            progress: Default::default(),
            live_summary: Some(LiveSummary {
                revision: REVISION,
                corpus_identity: replaced_identity.clone(),
                rows: Arc::from([LivePatternTotal {
                    name: Arc::from("p"),
                    total: 1,
                }]),
                preview: Arc::from([]),
                examples: Default::default(),
                capture_catalog: Arc::from([]),
                publication_attributes: Arc::from([]),
            }),
        };
        assert!(matches!(
            project_run(&store, &id, &view).await,
            Err(error) if error.message().contains("corpus for this run has changed")
        ));
        completed.corpus_identity = replaced_identity;
        assert!(view.state.apply_terminal(CoordinatorEvent::Completed {
            revision: REVISION,
            snapshot: Arc::new(completed),
        }));
        view.live_summary = None;
        assert!(matches!(
            project_run(&store, &id, &view).await,
            Err(error) if error.message().contains("corpus for this run has changed")
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn batched_project_occurrences_and_document_inventory_match_reference_oracle() {
        use std::path::PathBuf;
        use std::sync::Arc;

        use lingrep_core::corpus::{
            AdmittedCorpusEvent, AdmittedSentence, DiscoveryReport, DocumentId, InventoryStats,
            MetadataScalar, MetadataValue, SourceDocument, TraversalHighWater, TraversalLimits,
        };
        use lingrep_core::spill::TempBudget;
        use lingrep_core::token_match::{AttributeKey, TokenInfo};
        use lingrep_corpus::{
            AdmissionIdentity, AnalysisInputs, BuildConfig, CorpusBuilder, DictionaryFingerprint,
            ReaderIdentity, TrustClass,
        };

        use crate::corpus_runtime::{CorpusIdentity, CorpusRuntime};
        use crate::result_index::ResultIndexWriter;
        use crate::server_context::ServerContext;
        use crate::snapshot::{MatchRef, PatternKey};

        let docs = 300usize;
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("parity.lingcorpus");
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
                temp_budget: Arc::new(TempBudget::new(32 * 1024 * 1024)),
                sentence_metadata_keys: Vec::new(),
            },
            &destination,
        )
        .unwrap();
        let sentence = vec![
            TokenInfo::default()
                .with_orth("走る")
                .with_lemma("走る")
                .with_pos("VERB"),
            TokenInfo::default()
                .with_orth("猫")
                .with_lemma("猫")
                .with_pos("NOUN"),
            TokenInfo::default().with_orth("。"),
        ];
        let observation = builder.source_observation();
        let mut inv_digest = blake3::Hasher::new();
        for doc in 0..docs {
            let logical = format!("doc_{doc:03}.md");
            inv_digest.update(&(logical.len() as u64).to_le_bytes());
            inv_digest.update(logical.as_bytes());
            builder
                .register_source_document(&SourceDocument {
                    ordinal: doc as u64,
                    logical_name: logical.clone(),
                    path: PathBuf::from(format!("/unused/{logical}")),
                    target_group_ordinal: doc as u64,
                    external_target: false,
                })
                .unwrap();
            observation.begin_source(&logical).unwrap();
            observation.update_source_bytes(logical.as_bytes()).unwrap();
            observation.end_source().unwrap();
            builder
                .push_corpus_event(&AdmittedCorpusEvent::DocumentStart {
                    id: DocumentId::new(doc as u64),
                    source_name: logical.clone(),
                    metadata: vec![
                        (
                            "title".into(),
                            MetadataValue::Scalar(MetadataScalar::String(format!(
                                "作品_É{doc:03}"
                            ))),
                        ),
                        (
                            "author".into(),
                            MetadataValue::Scalar(MetadataScalar::String(format!(
                                "著者_{}",
                                doc % 2
                            ))),
                        ),
                    ]
                    .into_boxed_slice(),
                })
                .unwrap();
            let pending = builder
                .push_corpus_event(&AdmittedCorpusEvent::Sentence(AdmittedSentence {
                    annotations: Box::new([]),
                    structure: Default::default(),
                    id: lingrep_core::corpus::SentenceId::new(doc as u64),
                    document_id: DocumentId::new(doc as u64),
                    document_sentence_ordinal: 0,
                    text: String::new(),
                    words: None,
                    document_relations: None,
                    enhanced_graph: None,
                    active_labels: Box::new([]),
                    metadata: Box::new([]),
                }))
                .unwrap()
                .unwrap();
            pending.push_tokenized_sentence(&sentence).unwrap();
            builder
                .push_corpus_event(&AdmittedCorpusEvent::DocumentEnd {
                    id: DocumentId::new(doc as u64),
                })
                .unwrap();
        }
        let artifact = builder
            .finish(DiscoveryReport {
                inventory: InventoryStats {
                    documents: docs as u64,
                    distinct_targets: docs as u64,
                    alias_documents: 0,
                    max_target_multiplicity: 1,
                    external_targets: 0,
                },
                configured_limits: TraversalLimits::default(),
                observed: TraversalHighWater::default(),
                ordered_inventory_digest: *inv_digest.finalize().as_bytes(),
            })
            .unwrap();
        let identity = lingrep_corpus::format_identity(artifact.analysis_identity().as_bytes());
        let context = Arc::new(ServerContext::new("/unused/parity.dic").unwrap());
        let runtime = CorpusRuntime::from_ready(CorpusIdentity::new(&identity), artifact, context);
        let ready = runtime.ready().await.unwrap();
        let pub_attrs: Arc<[AttributeKey]> = Arc::from([
            AttributeKey::new("text").unwrap(),
            AttributeKey::new("lemma").unwrap(),
            AttributeKey::new("upos").unwrap(),
        ]);
        let pat0 = PatternKey::new(0).unwrap();
        let pub_attrs_bg = Arc::clone(&pub_attrs);
        let (index, occurrences) = tokio::task::spawn_blocking(move || {
            let budget = Arc::new(lingrep_core::spill::TempBudget::new(
                crate::result_index::SERVER_DISK_BUDGET,
            ));
            let mut writer = ResultIndexWriter::new(pub_attrs_bg, &budget).unwrap();
            let mut occs = Vec::new();
            for doc in 0..docs as u64 {
                let mut occ = super::ResultOccurrence::from_reference(
                    doc,
                    MatchRef {
                        basic_dependency: None,
                        sentence_index: doc,
                        span: 0..2,
                        pattern_key: pat0,
                        captures: Box::default(),
                        graph_bindings: Box::default(),
                        interpretations: Box::default(),
                        lexical: None,
                        in_chain: false,
                    },
                );
                occ.source_name = Arc::from(format!("doc_{doc:03}.md"));
                writer.append_occurrence(&mut occ).unwrap();
                occs.push(occ);
            }
            (writer.finish().unwrap(), occs)
        })
        .await
        .unwrap();

        // 1. Batched project_occurrences matches single-row projection identically (including duplicate sentence ordinals).
        let patterns = vec!["p0".to_owned()];
        let batch_input = vec![
            occurrences[0].clone(),
            occurrences[0].clone(),
            occurrences[120].clone(),
            occurrences[249].clone(),
        ];
        let batched = super::project_occurrences(
            &ready,
            &batch_input,
            super::ProjectionCatalog::Live {
                patterns: &patterns,
                captures: &[],
            },
            &pub_attrs,
            super::INSPECTION_BYTES,
            super::OccurrenceOutput::Matches,
        )
        .await
        .ok()
        .unwrap();
        let mut single = Vec::new();
        for occ in &batch_input {
            single.extend(
                super::project_occurrences(
                    &ready,
                    std::slice::from_ref(occ),
                    super::ProjectionCatalog::Live {
                        patterns: &patterns,
                        captures: &[],
                    },
                    &pub_attrs,
                    super::INSPECTION_BYTES,
                    super::OccurrenceOutput::Matches,
                )
                .await
                .ok()
                .unwrap(),
            );
        }
        assert_eq!(batched, single);

        let mut decoder =
            super::SentenceProjection::new(&ready, &pub_attrs, super::INSPECTION_BYTES)
                .ok()
                .unwrap();
        for (range, blocks) in [
            (5..10, 1),
            (0..6, 1),
            (260..267, 2),
            (256..260, 2),
            (1..3, 3),
        ] {
            let input = &occurrences[range];
            let catalog = || super::ProjectionCatalog::Live {
                patterns: &patterns,
                captures: &[],
            };
            let (shared, _) = super::project_occurrences_with_provenance(
                &mut decoder,
                input,
                catalog(),
                super::OccurrenceOutput::Matches,
            )
            .await
            .ok()
            .unwrap();
            let fresh = super::project_occurrences(
                &ready,
                input,
                catalog(),
                &pub_attrs,
                super::INSPECTION_BYTES,
                super::OccurrenceOutput::Matches,
            )
            .await
            .ok()
            .unwrap();
            assert_eq!(shared, fresh);
            assert_eq!(decoder.decoded_blocks(), blocks);
        }

        // 2. Unfiltered and filtered document_inventory cover auto-page jump, clamped offset, unaligned offset, and absent selection.
        for q in ["", "著者_1", "作品_é", "該当なし"] {
            let matching: Vec<u64> = (0..docs as u64)
                .filter(|d| match q {
                    "著者_1" => d % 2 == 1,
                    "該当なし" => false,
                    _ => true,
                })
                .collect();
            let cases = [
                (None, None),
                (matching.get(115).copied(), None),
                (matching.first().copied(), Some(500)),
                (matching.get(10).copied(), Some(25)),
                (Some(999), None),
                (Some(999), Some(500)),
            ];
            for (sel, off) in cases {
                let inv = super::document_inventory(&index, &ready, pat0, sel, off, q)
                    .await
                    .ok()
                    .unwrap();
                let expected_pos =
                    sel.and_then(|s| matching.iter().position(|&d| d == s).map(|p| p as u64));
                let expected_offset = off
                    .unwrap_or_else(|| expected_pos.unwrap_or(0) / 100 * 100)
                    .min((matching.len() as u64).saturating_sub(1) / 100 * 100);
                let expected_docs: Vec<u64> = matching
                    .iter()
                    .skip(expected_offset as usize)
                    .take(100)
                    .copied()
                    .collect();
                assert_eq!(
                    inv.total,
                    matching.len() as u64,
                    "q={q:?} sel={sel:?} off={off:?}"
                );
                assert_eq!(
                    inv.offset, expected_offset,
                    "q={q:?} sel={sel:?} off={off:?}"
                );
                assert_eq!(
                    inv.position, expected_pos,
                    "q={q:?} sel={sel:?} off={off:?}"
                );
                assert_eq!(
                    inv.previous,
                    expected_pos
                        .and_then(|p| p.checked_sub(1))
                        .map(|p| matching[p as usize]),
                    "q={q:?} sel={sel:?} off={off:?}"
                );
                assert_eq!(
                    inv.next,
                    expected_pos.and_then(|p| matching.get(p as usize + 1).copied()),
                    "q={q:?} sel={sel:?} off={off:?}"
                );
                assert_eq!(
                    inv.documents.iter().map(|d| d.ordinal).collect::<Vec<_>>(),
                    expected_docs,
                    "q={q:?} sel={sel:?} off={off:?}"
                );
                assert_eq!(
                    inv.selected.as_ref().map(|d| d.ordinal),
                    expected_pos.map(|p| matching[p as usize]),
                    "q={q:?} sel={sel:?} off={off:?}"
                );
            }
        }
    }
}
