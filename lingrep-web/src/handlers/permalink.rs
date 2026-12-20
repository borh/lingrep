use axum::{
    Form, Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};

use crate::{
    corpus_context::identity_digest,
    permalink::{self, MAX_PATTERN_BYTES, PermalinkError},
    search_scope::SearchScope,
    state::RequestStore,
};

#[derive(Deserialize)]
struct PermalinkForm {
    #[serde(default)]
    search_scope: Option<String>,
    #[serde(default)]
    for_question: bool,
    pattern: String,
    /// An absent key selects the server's default corpus.
    #[serde(default)]
    corpus: Option<String>,
    /// An absent value retains the recipient's retention default.
    #[serde(default)]
    retained: Option<usize>,
    /// Absent fields omit link keys and retain recipient defaults.
    #[serde(default)]
    derive_compounds: Option<bool>,
    #[serde(default)]
    compound_category: Option<String>,
    #[serde(default)]
    compound_length: crate::snapshot::CompoundLength,
    #[serde(default)]
    document_reach: Option<bool>,
    #[serde(default)]
    policy_drops: Option<bool>,
    #[serde(default)]
    overlaps: Option<String>,
}

#[derive(Serialize)]
struct PathResponse {
    path: String,
}

#[derive(Serialize)]
struct ErrorResponse {
    error: &'static str,
}

pub fn routes() -> Router<RequestStore> {
    Router::new().route("/permalink", post(create_permalink))
}

async fn create_permalink(
    State(store): State<RequestStore>,
    Form(form): Form<PermalinkForm>,
) -> Response {
    if form.pattern.len() > MAX_PATTERN_BYTES {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "too_large");
    }
    let scope = match SearchScope::parse(form.search_scope.as_deref()) {
        Ok(scope) => scope,
        Err(_) => return error(StatusCode::BAD_REQUEST, "invalid_scope"),
    };
    let Some(slot) = store.corpora.resolve(form.corpus.as_deref()) else {
        return error(StatusCode::NOT_FOUND, "unknown_corpus");
    };
    // Read current readiness without calling `start_or_observe`, so link
    // generation omits `c` for cold corpora rather than triggering a build.
    let ready = slot.runtime.ready().await;
    let scope = if form.for_question && !scope.selects_every_section() {
        let Some(ready) = ready.as_ref() else {
            return error(StatusCode::CONFLICT, "corpus_unavailable");
        };
        match super::scope_clause(ready, &scope).await {
            Ok(clause) => SearchScope::filter(None, true, clause),
            Err((status, reason)) => return error(status, reason),
        }
    } else {
        scope
    };
    let digest = ready.as_ref().map(|ready| identity_digest(&ready.identity));
    let retained = form
        .retained
        .filter(|n| *n != 0)
        .map(|asked| asked.clamp(1, store.config.detail_limits.max_kwic));
    // Return a query-only target (`?...`) to preserve the current mount path.
    match permalink::encode_query_only(
        &form.pattern,
        slot.name.as_str(),
        digest.as_deref(),
        retained,
    ) {
        Ok(mut path) => {
            if form.derive_compounds == Some(false) {
                path.push_str("&d=0");
            }
            if form.compound_category.as_deref() == Some("source") {
                path.push_str("&g=source");
            }
            match form.compound_length {
                crate::snapshot::CompoundLength::Pairs => path.push_str("&l=2"),
                crate::snapshot::CompoundLength::ThroughThree => path.push_str("&l=3"),
                crate::snapshot::CompoundLength::All => {}
            }
            if form.document_reach == Some(false) {
                path.push_str("&n=0");
            }
            if form.policy_drops == Some(true) {
                path.push_str("&p=1");
            }
            permalink::push_run_options(
                &mut path,
                crate::snapshot::overlaps_of_form(form.overlaps.as_deref()),
                form.search_scope.is_some().then_some(&scope),
            );
            let table = crate::patterns::word_vectors();
            let vectors = if table.is_some() {
                match store
                    .coordinators
                    .pattern_task(move || crate::patterns::resolved_vectors(&form.pattern, table))
                    .await
                {
                    Ok(vectors) => vectors,
                    Err(error) => return super::pattern_task_error(error),
                }
            } else {
                None
            };
            match permalink::pin_vectors(path, vectors) {
                Ok(path) => (StatusCode::OK, Json(PathResponse { path })).into_response(),
                Err(_) => error(StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
            }
        }
        Err(PermalinkError::TooLarge) => error(StatusCode::PAYLOAD_TOO_LARGE, "too_large"),
        Err(error @ PermalinkError::Malformed) => super::server_error(error),
    }
}

fn error(status: StatusCode, message: &'static str) -> Response {
    (status, Json(ErrorResponse { error: message })).into_response()
}
