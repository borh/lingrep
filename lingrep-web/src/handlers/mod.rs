pub(crate) mod asset;
pub mod catalogs;
pub mod compare;
pub mod corpus_context;
pub mod editor_assets;
pub(crate) mod exploration;
pub mod export;
pub mod frequency;
pub mod help;
pub mod index;
pub mod inspect;
mod live_summary;
pub mod neighbors;
mod overlaps;
mod pattern_compare;
pub mod pattern_detail;
pub mod pattern_editor;
pub mod permalink;
mod published_overlaps;
mod reading;
pub mod results_assets;
pub mod sample;
pub mod search;
pub mod section_analysis;
pub mod stream;

pub use index::index_page;
pub use search::search;
pub use stream::routes as stream_routes;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use askama::Template;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use lingrep_core::corpus::SentenceId;
use lingrep_corpus::{CorpusArtifact, CorpusError, ProvenanceView, SentenceProvenance};

use crate::coordinator::SnapshotLookupError;
use crate::corpus_runtime::{CacheReadiness, CorpusRuntime, ReadyCorpus};
use crate::inspection::{InspectionError, SnapshotInspector};
use crate::revision::{RevisionId, WorkbenchId};
use crate::search_scope::SearchScope;
use crate::snapshot::{CompletedSnapshot, MatchRef};
use crate::state::RequestStore;

/// The `--where` clause that selects `scope` in `ready`, or `None` for the
/// whole corpus.
async fn scope_clause(
    ready: &ReadyCorpus,
    scope: &SearchScope,
) -> Result<Option<String>, (StatusCode, &'static str)> {
    let unsupported = (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_scope");
    if scope.selects_every_section() {
        return scope.where_clause(&[]).map_err(|_| unsupported);
    }
    let unavailable = (StatusCode::CONFLICT, "corpus_unavailable");
    let provenance = ready.provenance().await.map_err(|_| unavailable)?;
    let labels = provenance
        .section_coverage(lingrep_corpus::MAX_SECTION_LABELS)
        .await
        .map_err(|_| unavailable)?;
    let all = labels
        .into_iter()
        .map(|label| label.label)
        .collect::<Vec<_>>();
    scope.where_clause(&all).map_err(|_| unsupported)
}

pub(crate) struct BoundProvenance {
    artifact: Arc<CorpusArtifact>,
    view: Arc<ProvenanceView>,
}

impl BoundProvenance {
    async fn open(ready: &ReadyCorpus) -> Result<Self, CorpusError> {
        let view = ready.provenance().await?;
        Ok(Self {
            artifact: Arc::clone(&ready.artifact),
            view,
        })
    }

    async fn open_or_degrade(ready: &ReadyCorpus) -> Option<Self> {
        Self::open(ready)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "provenance view unavailable; rendering without it");
            })
            .ok()
    }
}

/// Unified detail-endpoint error. Covers snapshot lookup, corpus staleness,
/// and inspection failures across `inspect`, pattern detail, and hit detail so
/// all report the same status/message for the same underlying condition
/// (in particular, a stale corpus is a 409 everywhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndpointInspectionError {
    UnknownWorkbench,
    StaleSnapshot,
    StaleCorpus,
    UnknownPattern,
    UnknownReference,
    InvalidSpan,
    CacheCorruption,
    UnknownToken,
}

impl From<SnapshotLookupError> for EndpointInspectionError {
    fn from(error: SnapshotLookupError) -> Self {
        match error {
            SnapshotLookupError::UnknownWorkbench => Self::UnknownWorkbench,
            SnapshotLookupError::StaleSnapshot => Self::StaleSnapshot,
        }
    }
}

impl From<InspectionError> for EndpointInspectionError {
    fn from(error: InspectionError) -> Self {
        match error {
            InspectionError::StaleCorpus => Self::StaleCorpus,
            InspectionError::UnknownPattern => Self::UnknownPattern,
            InspectionError::UnknownReference => Self::UnknownReference,
            InspectionError::InvalidSpan => Self::InvalidSpan,
            InspectionError::CacheCorruption => Self::CacheCorruption,
            InspectionError::UnknownToken => Self::UnknownToken,
        }
    }
}

pub(crate) fn inspection_response(error: EndpointInspectionError) -> Response {
    match error {
        EndpointInspectionError::UnknownWorkbench
        | EndpointInspectionError::UnknownPattern
        | EndpointInspectionError::UnknownReference
        | EndpointInspectionError::UnknownToken => sanitized(
            StatusCode::NOT_FOUND,
            "inspector.not_found",
            "Inspection target not found.",
        ),
        EndpointInspectionError::StaleSnapshot => sanitized(
            StatusCode::CONFLICT,
            "inspector.stale_results",
            "Newer results are available. Refresh this result to inspect it.",
        ),
        EndpointInspectionError::StaleCorpus => sanitized(
            StatusCode::CONFLICT,
            "inspector.stale_corpus",
            "These results belong to an older corpus cache. Search again to inspect current results.",
        ),
        EndpointInspectionError::InvalidSpan => sanitized(
            StatusCode::CONFLICT,
            "inspector.invalid_span",
            "The saved token range is invalid. Search again.",
        ),
        EndpointInspectionError::CacheCorruption => sanitized(
            StatusCode::INTERNAL_SERVER_ERROR,
            "inspector.unreadable",
            "The corpus data could not be read.",
        ),
    }
}

pub(crate) async fn corrupt_artifact_response(
    runtime: &CorpusRuntime,
    read: &ReadyCorpus,
) -> Response {
    let message = corrupt_artifact_message(runtime, read).await;
    sanitized(
        StatusCode::INTERNAL_SERVER_ERROR,
        message.key,
        message.english,
    )
}

struct CorruptArtifactMessage {
    key: &'static str,
    english: &'static str,
    japanese: &'static str,
}

async fn corrupt_artifact_message(
    runtime: &CorpusRuntime,
    read: &ReadyCorpus,
) -> CorruptArtifactMessage {
    runtime.invalidator().invalidate_corrupt(read).await;
    match *runtime.readiness().borrow() {
        CacheReadiness::Checking | CacheReadiness::Building { .. } => CorruptArtifactMessage {
            key: "corpus.rebuilding",
            english: "The corpus cache is damaged and is being rebuilt. Search again when the corpus is ready.",
            japanese: "コーパスキャッシュが破損しているため、再構築しています。コーパスの準備ができてから、もう一度検索してください。",
        },
        CacheReadiness::Ready { .. } => CorruptArtifactMessage {
            key: "corpus.rebuilt",
            english: "The corpus cache was damaged and has been rebuilt. Search again.",
            japanese: "コーパスキャッシュが破損していたため、再構築しました。もう一度検索してください。",
        },
        CacheReadiness::Failed { .. } => CorruptArtifactMessage {
            key: "corpus.damaged",
            english: "The corpus data is damaged. This corpus is unavailable until the server is restarted.",
            japanese: "コーパスデータが破損しています。サーバーを再起動するまで、このコーパスは利用できません。",
        },
    }
}

pub(crate) fn render_or_500<T: Template>(template: T) -> Response {
    template.render().map(Html).map_or_else(
        |error| {
            tracing::error!(%error, "template rendering failed");
            sanitized(
                StatusCode::INTERNAL_SERVER_ERROR,
                "status.server_error",
                SERVER_ERROR_MESSAGE,
            )
        },
        IntoResponse::into_response,
    )
}

const SERVER_ERROR_MESSAGE: &str = "Could not complete this request. Try again. If it fails again, ask the server operator to check the logs.";

pub(crate) fn pattern_task_error(error: crate::coordinator::PatternTaskError) -> Response {
    match error {
        crate::coordinator::PatternTaskError::Busy => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pattern workers are busy. Try again.".into(),
        )
        .into_response(),
        crate::coordinator::PatternTaskError::Worker(error) => server_error(error),
    }
}

pub(super) fn server_error(error: impl std::fmt::Debug) -> Response {
    ApiError::server(error).into_response()
}

/// The JSON error reply of both front ends: `{"error": message}`, with a
/// `"code"` the page translates when set.
pub(crate) struct ApiError {
    status: StatusCode,
    message: Cow<'static, str>,
    code: Option<&'static str>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: Cow<'static, str>) -> Self {
        Self {
            status,
            message,
            code: None,
        }
    }

    /// Logs `error` and replies with the generic `server_error` message.
    pub(crate) fn server(error: impl std::fmt::Debug) -> Self {
        tracing::error!(?error, "request failed");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: SERVER_ERROR_MESSAGE.into(),
            code: Some("server_error"),
        }
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        #[derive(serde::Serialize)]
        struct Body<'a> {
            error: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            code: Option<&'static str>,
        }
        let body = Body {
            error: &self.message,
            code: self.code,
        };
        (self.status, axum::Json(body)).into_response()
    }
}

pub(crate) fn sanitized(status: StatusCode, key: &'static str, message: &'static str) -> Response {
    (
        status,
        Html(format!(
            "<div class=\"alert alert-error\" data-i18n=\"{key}\">{message}</div>"
        )),
    )
        .into_response()
}

/// Resolve the displayed snapshot for `workbench`/`revision` and bind a
/// [`SnapshotInspector`] against the currently-ready cache of **the workbench's
/// own corpus**. Shared by `inspect`, pattern detail, and hit detail so all
/// fail the same way for the same underlying condition.
///
/// The returned runtime is the one every later step of the same request must
/// use — notably [`decode_refs`], whose corruption teardown has to reach the
/// corpus that was actually read and no other.
pub(crate) async fn bound_inspector(
    store: &RequestStore,
    workbench: &WorkbenchId,
    revision: RevisionId,
) -> Result<
    (
        Arc<CompletedSnapshot>,
        SnapshotInspector,
        ReadyCorpus,
        Arc<CorpusRuntime>,
    ),
    EndpointInspectionError,
> {
    let snapshot = store
        .coordinators
        .displayed_snapshot(workbench, revision)
        .await?;
    // The workbench's corpus, not the store's default: a workbench is bound to
    // one corpus at admission (B3), and that binding is what makes the
    // identity check in `SnapshotInspector::bind` below succeed.
    //
    // The `UnknownWorkbench` arm is not dead: `displayed_snapshot` above raises
    // it for a missing entry, so this one is only reachable when the entry is
    // evicted between the two lookups.
    let runtime = store
        .coordinators
        .bound_corpus(workbench)
        .await
        .ok_or(EndpointInspectionError::UnknownWorkbench)?;
    let ready = runtime
        .ready()
        .await
        .ok_or(EndpointInspectionError::StaleCorpus)?;
    let reader = ready
        .reader()
        .map_err(|_| EndpointInspectionError::CacheCorruption)?;
    let inspector = SnapshotInspector::bind(Arc::clone(&snapshot), reader)?;
    Ok((snapshot, inspector, ready, runtime))
}

/// Read provenance for `ids`, aligned to input order. Provenance is an
/// enhancement: an absent store or a read error degrades to all-`None` so the
/// caller renders without it rather than failing.
pub(crate) async fn read_provenance(
    provenance: Option<&BoundProvenance>,
    ids: &[SentenceId],
) -> Vec<Option<SentenceProvenance>> {
    let Some(provenance) = provenance else {
        return vec![None; ids.len()];
    };
    let mut page = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(lingrep_corpus::MAX_PROVENANCE_PAGE_SIZE) {
        let ordinals = chunk.iter().map(|id| id.get()).collect::<Vec<_>>();
        match provenance
            .artifact
            .sentence_provenance_page(&provenance.view, &ordinals)
            .await
        {
            Ok(sentences) => page.extend(sentences),
            Err(error) => return provenance_or_degrade(Err(error), ids.len()),
        }
    }
    provenance_or_degrade(Ok(page), ids.len())
}

/// Provenance is an enhancement: a read error degrades to an aligned all-`None`
/// result (rendered without provenance) rather than failing the request. Pure
/// over the `Result` so both branches are testable without a live database.
fn provenance_or_degrade(
    result: Result<Vec<Option<SentenceProvenance>>, CorpusError>,
    len: usize,
) -> Vec<Option<SentenceProvenance>> {
    match result {
        Ok(page) if page.len() == len => page,
        Ok(_) => vec![None; len],
        Err(error) => {
            tracing::warn!(%error, "provenance read failed; rendering without it");
            vec![None; len]
        }
    }
}

async fn inspect_reference(
    runtime: &CorpusRuntime,
    ready: &ReadyCorpus,
    inspector: &SnapshotInspector,
    reference: &MatchRef,
) -> Result<crate::inspection::MatchInspection, Response> {
    let reader = inspector.reader_clone();
    let index = reference.sentence_index;
    let tokens = match tokio::task::spawn_blocking(move || reader.decode_sentences(&[index])).await
    {
        Ok(Ok(mut rows)) => rows
            .pop()
            .flatten()
            .ok_or_else(invalid_provenance_response)?,
        Ok(Err(_)) => return Err(corrupt_artifact_response(runtime, ready).await),
        Err(error) => return Err(server_error(error)),
    };
    match inspector.project_reference(
        &tokens,
        reference,
        crate::inspection::WHOLE_SENTENCE_CONTEXT,
    ) {
        Ok(view) => Ok(view),
        Err(InspectionError::InvalidSpan) => Err(invalid_provenance_response()),
        Err(_) => Err(corrupt_artifact_response(runtime, ready).await),
    }
}

pub(crate) async fn decode_refs(
    runtime: &CorpusRuntime,
    ready: &ReadyCorpus,
    inspector: &SnapshotInspector,
    refs: &[&MatchRef],
) -> Result<HashMap<u64, lingrep_core::token_match::BoundTokenSentence>, Response> {
    let mut unique: Vec<u64> = refs.iter().map(|r| r.sentence_index).collect();
    unique.retain(|&index| index < ready.artifact.sentence_count());
    unique.sort_unstable();
    unique.dedup();

    let mut map = HashMap::with_capacity(unique.len());
    for chunk in unique.chunks(crate::corpus_runtime::CORPUS_DECODE_CHUNK) {
        let reader = inspector.reader_clone();
        let chunk_vec = chunk.to_vec();
        // One blocking job PER chunk; the await between chunks yields the worker.
        let decoded =
            tokio::task::spawn_blocking(move || reader.decode_display_sentences(&chunk_vec)).await;
        match decoded {
            Ok(Ok(values)) => {
                for (index, value) in chunk.iter().zip(values) {
                    map.insert(*index, value);
                }
            }
            Ok(Err(_)) => return Err(corrupt_artifact_response(runtime, ready).await),
            Err(error) => return Err(server_error(error)),
        }
    }
    Ok(map)
}

pub(crate) fn invalid_provenance_response() -> Response {
    sanitized(
        StatusCode::CONFLICT,
        "inspector.invalid_provenance",
        "The saved match location is invalid. Search again.",
    )
}

#[cfg(test)]
mod tests {
    async fn reply(response: super::Response) -> (axum::http::StatusCode, serde_json::Value) {
        use http_body_util::BodyExt;
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn json_errors_carry_their_message_and_a_code_only_when_set() {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        assert_eq!(
            reply(super::ApiError::new(StatusCode::GONE, "Gone.".into()).into_response()).await,
            (StatusCode::GONE, serde_json::json!({"error": "Gone."}))
        );
        assert_eq!(
            reply(super::server_error("cause")).await,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({"error": super::SERVER_ERROR_MESSAGE, "code": "server_error"})
            )
        );
        assert_eq!(
            reply(super::pattern_task_error(
                crate::coordinator::PatternTaskError::Busy
            ))
            .await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                serde_json::json!({"error": "Pattern workers are busy. Try again."})
            )
        );
    }

    #[test]
    fn invalid_provenance_aborts_the_whole_detail_request() {
        assert_eq!(
            super::invalid_provenance_response().status(),
            axum::http::StatusCode::CONFLICT
        );
    }
}

#[cfg(test)]
mod corrupt_artifact_response_tests {
    use std::sync::Arc;

    use http_body_util::BodyExt;

    use super::corrupt_artifact_response;
    use crate::corpus_runtime::{CacheReadiness, CorpusRuntime, ReadyCorpus};
    use crate::server_context::ServerContext;

    async fn wait_ready(runtime: &CorpusRuntime) -> ReadyCorpus {
        runtime
            .readiness()
            .wait_for(|readiness| matches!(readiness, CacheReadiness::Ready { .. }))
            .await
            .unwrap();
        runtime.ready().await.unwrap()
    }

    async fn body(response: axum::response::Response) -> String {
        assert_eq!(
            response.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn the_message_states_what_the_runtime_does_about_the_report() {
        let directory = tempfile::tempdir().unwrap();
        let corpus = directory.path().join("corpus.jsonl");
        std::fs::write(&corpus, "{\"sentences\":[\"猫。\"]}\n").unwrap();
        let dictionary = lingrep_core::testing::MiniDictionary::new();
        let context = Arc::new(ServerContext::new(dictionary.path()).unwrap());
        let runtime = CorpusRuntime::new(Arc::clone(&context), &corpus).unwrap();
        runtime.start_or_observe().await;
        let first = wait_ready(&runtime).await;

        let permit = context.build_permit().acquire_owned().await.unwrap();
        let rebuilding = body(corrupt_artifact_response(&runtime, &first).await).await;
        assert!(rebuilding.contains("is being rebuilt"), "{rebuilding}");
        assert!(
            rebuilding.contains("data-i18n=\"corpus.rebuilding\""),
            "{rebuilding}"
        );
        drop(permit);
        let rebuilt = wait_ready(&runtime).await;

        let stale = body(corrupt_artifact_response(&runtime, &first).await).await;
        assert!(stale.contains("has been rebuilt"), "{stale}");
        assert!(stale.contains("data-i18n=\"corpus.rebuilt\""), "{stale}");

        let failed = body(corrupt_artifact_response(&runtime, &rebuilt).await).await;
        assert!(
            failed.contains("unavailable until the server is restarted"),
            "{failed}"
        );
        assert!(failed.contains("data-i18n=\"corpus.damaged\""), "{failed}");
    }
}

#[cfg(test)]
mod read_provenance_tests {
    use super::{provenance_or_degrade, read_provenance};
    use lingrep_core::corpus::SentenceId;
    use lingrep_corpus::CorpusError;

    #[tokio::test]
    async fn without_a_store_yields_aligned_none() {
        let ids = [SentenceId::new(0), SentenceId::new(1)];
        let result = read_provenance(None, &ids).await;
        assert_eq!(result.len(), 2);
        assert!(result.iter().all(Option::is_none));
    }

    #[test]
    fn a_read_error_degrades_to_aligned_none() {
        let degraded = provenance_or_degrade(
            Err(CorpusError::InvalidFormat {
                component: "provenance.sqlite",
                message: "injected".into(),
            }),
            3,
        );
        assert_eq!(degraded.len(), 3);
        assert!(degraded.iter().all(Option::is_none));
    }
}
