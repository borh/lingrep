use askama::Template;
use axum::{
    Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;

use crate::inspection::{InspectionError, WHOLE_SENTENCE_CONTEXT};
use crate::published_overlaps::{OverlapRelation, OverlapReport, PAGE_SIZE, compare};
use crate::revision::{RevisionId, WorkbenchId};
use crate::snapshot::PatternKey;
use crate::state::RequestStore;
use crate::templates::{KwicTokenData, format_count};

use super::EndpointInspectionError;

pub(super) fn routes() -> Router<RequestStore> {
    Router::new()
        .route(
            "/published-overlaps/{workbench_id}/{revision}/{pattern}",
            get(published_overlaps),
        )
        .route(
            "/indexed-hit/{workbench_id}/{revision}/{pattern}/{sequence}",
            get(indexed_hit),
        )
}

#[derive(Deserialize)]
struct Selection {
    other: usize,
    #[serde(default)]
    relation: Option<String>,
    #[serde(default)]
    start: u64,
}

#[derive(Template)]
#[template(path = "fragments/published_overlaps.html")]
struct PublishedOverlaps<'a> {
    workbench_id: &'a str,
    revision: u64,
    focus: usize,
    other: usize,
    focus_name: &'a str,
    other_name: &'a str,
    relation: Option<OverlapRelation>,
    previous: Option<u64>,
    report: OverlapReport,
}

impl PublishedOverlaps<'_> {
    fn count(&self, index: usize) -> String {
        format_count(self.report.counts[index])
    }

    fn relation_query(&self) -> String {
        self.relation
            .map_or_default(|relation| format!("&relation={}", relation.token()))
    }
}

#[derive(Template)]
#[template(path = "fragments/published_overlap_notice.html")]
struct OverlapNotice {
    message: Notice,
}

enum Notice {
    Unavailable,
    Omitted,
    Busy,
}

impl Notice {
    fn response(self) -> Response {
        super::render_or_500(OverlapNotice { message: self })
    }
}

async fn published_overlaps(
    State(store): State<RequestStore>,
    Path((id, revision, focus)): Path<(String, u64, usize)>,
    Query(selection): Query<Selection>,
) -> Response {
    let workbench = WorkbenchId::new(&id);
    let snapshot = match store
        .coordinators
        .displayed_snapshot(&workbench, RevisionId(revision))
        .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => return super::inspection_response(error.into()),
    };
    let focus_key = PatternKey::new(focus);
    let other_key = PatternKey::new(selection.other);
    let (Some(focus_key), Some(other_key)) = (focus_key, other_key) else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    let (Some(left), Some(right)) = (snapshot.pattern(focus_key), snapshot.pattern(other_key))
    else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    if focus_key == other_key || left.components().is_some() || right.components().is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Some(index) = &snapshot.result_index else {
        return Notice::Unavailable.response();
    };
    if snapshot.oversized_omissions.is_some() {
        return Notice::Omitted.response();
    }
    let Some(_permit) = store.coordinators.try_acquire_scan_permit() else {
        return Notice::Busy.response();
    };
    let relation = match selection.relation.as_deref() {
        None | Some("") => None,
        Some("equal") => Some(OverlapRelation::Equal),
        Some("contains") => Some(OverlapRelation::Contains),
        Some("within") => Some(OverlapRelation::Within),
        Some("partial") => Some(OverlapRelation::Partial),
        Some(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let report = match compare(index, focus_key, other_key, relation, selection.start).await {
        Ok(report) => report,
        Err(error) => {
            tracing::warn!(%error, "could not compare indexed published matches");
            return Notice::Unavailable.response();
        }
    };
    if let Err(error) = store
        .coordinators
        .displayed_snapshot(&workbench, RevisionId(revision))
        .await
    {
        return super::inspection_response(error.into());
    }
    super::render_or_500(PublishedOverlaps {
        workbench_id: &id,
        revision,
        focus,
        other: selection.other,
        focus_name: &left.name,
        other_name: &right.name,
        relation,
        previous: (selection.start > 0).then(|| selection.start.saturating_sub(PAGE_SIZE as u64)),
        report,
    })
}

#[derive(Template)]
#[template(path = "fragments/indexed_overlap_hit.html")]
struct IndexedOverlapHit<'a> {
    lang: &'a str,
    pattern_name: &'a str,
    sequence: u64,
    tokens: Vec<KwicTokenData>,
}

async fn indexed_hit(
    State(store): State<RequestStore>,
    Path((id, revision, pattern, sequence)): Path<(String, u64, usize, u64)>,
) -> Response {
    let workbench = WorkbenchId::new(&id);
    let (snapshot, inspector, ready, runtime) =
        match super::bound_inspector(&store, &workbench, RevisionId(revision)).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    let Some(key) = PatternKey::new(pattern) else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    let Some(pattern) = snapshot.pattern(key) else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    let Some(index) = &snapshot.result_index else {
        return Notice::Unavailable.response();
    };
    let row = match index.reference(sequence).await {
        Ok(Some(row)) if row.reference.pattern_key == key => row,
        Ok(_) => return super::inspection_response(EndpointInspectionError::UnknownReference),
        Err(error) => return super::server_error(error),
    };
    let reference = &row.reference;
    let sentences = match super::decode_refs(&runtime, &ready, &inspector, &[reference]).await {
        Ok(sentences) => sentences,
        Err(response) => return response,
    };
    let Some(Some(tokens)) = sentences.get(&reference.sentence_index) else {
        return super::invalid_provenance_response();
    };
    let view = match inspector.project_reference(tokens, reference, WHOLE_SENTENCE_CONTEXT) {
        Ok(view) => view,
        Err(InspectionError::InvalidSpan) => return super::invalid_provenance_response(),
        Err(_) => return super::corrupt_artifact_response(&runtime, &ready).await,
    };
    if let Err(error) = store
        .coordinators
        .displayed_snapshot(&workbench, RevisionId(revision))
        .await
    {
        return super::inspection_response(error.into());
    }
    super::render_or_500(IndexedOverlapHit {
        lang: ready.language(),
        pattern_name: &pattern.name,
        sequence,
        tokens: view
            .tokens
            .iter()
            .map(super::pattern_detail::token_data)
            .collect(),
    })
}
