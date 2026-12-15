use axum::{
    Router,
    extract::{Path, State},
    response::Response,
    routing::get,
};

use crate::inspection::{InspectionError, WHOLE_SENTENCE_CONTEXT};
use crate::revision::{RevisionId, WorkbenchId};
use crate::snapshot::PatternKey;
use crate::state::RequestStore;
use crate::templates::TokenInspectionFragment;

use super::{EndpointInspectionError, bound_inspector, inspection_response};

pub fn routes() -> Router<RequestStore> {
    Router::new().route(
        "/inspect/{workbench_id}/{revision}/{pattern_key}/{reference_ordinal}/{token_index}",
        get(inspect_token),
    )
}

async fn inspect_token(
    State(store): State<RequestStore>,
    Path((workbench_id, revision, pattern_key, reference_ordinal, token_index)): Path<(
        String,
        u64,
        usize,
        usize,
        usize,
    )>,
) -> Response {
    match inspect(
        &store,
        WorkbenchId::new(workbench_id),
        RevisionId(revision),
        pattern_key,
        reference_ordinal,
        token_index,
    )
    .await
    {
        Ok(fragment) => super::render_or_500(fragment),
        Err(response) => response,
    }
}

#[allow(clippy::result_large_err)]
async fn inspect(
    store: &RequestStore,
    workbench: WorkbenchId,
    revision: RevisionId,
    pattern_index: usize,
    reference_ordinal: usize,
    token_index: usize,
) -> Result<TokenInspectionFragment, Response> {
    let (snapshot, inspector, ready, runtime) = bound_inspector(store, &workbench, revision)
        .await
        .map_err(inspection_response)?;
    let pattern = PatternKey::new(pattern_index)
        .ok_or_else(|| inspection_response(EndpointInspectionError::UnknownPattern))?;
    let inspection = match inspector
        .token(
            pattern,
            reference_ordinal,
            token_index,
            WHOLE_SENTENCE_CONTEXT,
        )
        .await
    {
        Ok(inspection) => inspection,
        Err(InspectionError::CacheCorruption) => {
            return Err(super::corrupt_artifact_response(&runtime, &ready).await);
        }
        Err(other) => return Err(inspection_response(other.into())),
    };
    let mut fragment = TokenInspectionFragment::new(inspection);
    if let Some(reference) = snapshot.match_ref(pattern, reference_ordinal)
        && let Ok(schema) = ready.artifact.token_schema()
        && crate::conllu_fields::RAW
            .iter()
            .all(|key| schema.keys().contains(key))
    {
        let reader = inspector.reader_clone();
        let ordinal = reference.sentence_index;
        let words = tokio::task::spawn_blocking(move || {
            reader.sentence_projection_bounded(ordinal, &*crate::conllu_fields::RAW, 128 * 1024)
        })
        .await;
        if let Ok(Ok(Some(words))) = words {
            use lingrep_core::token_match::{AttributeValueRef, TokenSequence};
            for (key, value) in crate::conllu_fields::fields(&words, token_index) {
                let text = match &value {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Array(values) => values
                        .iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    _ => continue,
                };
                fragment.machine_copy.push_str(&format!("\n{key}={text}"));
                fragment.annotations.push((key, text));
            }
            if !fragment.annotations.is_empty() {
                fragment.inspection.groups = fragment
                    .inspection
                    .groups
                    .into_vec()
                    .into_iter()
                    .filter(|group| group.fields.iter().any(|field| field.value.is_some()))
                    .collect();
            }
            for key in crate::conllu_fields::RAW.iter() {
                if let Some(AttributeValueRef::StringSet(values)) =
                    words.value_key(token_index, key)
                {
                    fragment
                        .raw_entries
                        .extend(values.iter().map(|v| format!("{key} · {v}")));
                }
            }
        }
    }
    Ok(fragment)
}
