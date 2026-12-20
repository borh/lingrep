use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, State},
    http::StatusCode,
    response::Html,
    routing::post,
};
use serde::{Deserialize, Serialize};

use crate::coordinator::{AdmitError, RevisionRequest};
use crate::revision::{RevisionId, WorkbenchId};
use crate::revision_status::project_revision_status;
use crate::snapshot::{CompoundCategory, Compounds, RunOptions, overlaps_of_form};
use crate::state::RequestStore;
use crate::templates::StreamContainer;

#[derive(Deserialize, Serialize)]
pub struct SearchForm {
    #[serde(default)]
    pub search_scope: Option<String>,
    pub pattern: String,
    /// Target corpus key from the page's hidden form field; defaults to the
    /// server's default corpus when absent.
    #[serde(default)]
    pub corpus: Option<String>,
    /// Sample size per pattern. Zero or omission requests the full concordance.
    #[serde(default)]
    pub retained: Option<usize>,
    #[serde(default)]
    pub derive_compounds: Option<bool>,
    #[serde(default)]
    pub compound_category: Option<String>,
    #[serde(default)]
    pub compound_length: Option<crate::snapshot::CompoundLength>,
    #[serde(default)]
    pub document_reach: Option<bool>,
    pub policy_drops: Option<bool>,
    #[serde(default)]
    pub index_results: Option<bool>,
    /// `keep` or `longest`; absent or any other value is the catalog's own
    /// treatment.
    #[serde(default)]
    pub overlaps: Option<String>,
}

/// Matches the compiler's 1 MiB `CompileLimits` source-byte ceiling.
const MAX_PATTERN_BYTES: usize = 1 << 20;

const CORPUS_CONFLICT_ALERT: &str = concat!(
    "<div class=\"alert alert-error\" role=\"status\" data-i18n=\"corpus.conflict\">",
    "This run belongs to a different corpus than the one this page was ",
    "opened for. Reload the page to search this corpus.</div>"
);

const REGISTRY_FULL_ALERT: &str = concat!(
    "<div class=\"alert alert-error\" role=\"status\" data-i18n=\"status.busy\">",
    "Server busy: too many active sessions. Try again shortly.</div>"
);

pub fn routes() -> Router<RequestStore> {
    Router::new()
        .route("/search/{workbench_id}", post(search))
        .route("/search/{workbench_id}/stop/{revision}", post(stop))
}

/// Stops the named revision's scan. A revision that already ended, or a newer
/// one, is left alone: the open stream reports whichever outcome applies.
pub async fn stop(
    State(store): State<RequestStore>,
    Path((workbench_id, revision)): Path<(String, u64)>,
) -> StatusCode {
    match store
        .coordinators
        .cancel(&WorkbenchId::new(&workbench_id), RevisionId(revision))
        .await
    {
        Ok(_) => StatusCode::NO_CONTENT,
        Err(_) => StatusCode::NOT_FOUND,
    }
}

pub async fn search(
    State(store): State<RequestStore>,
    Path(workbench_id): Path<String>,
    Form(form): Form<SearchForm>,
) -> Html<String> {
    if form.pattern.len() > MAX_PATTERN_BYTES {
        return Html(
            "<div class=\"alert alert-error\" role=\"status\" data-i18n=\"status.pattern_too_large\">The pattern is too large to search. Remove unused definitions and try again.</div>"
                .to_string(),
        );
    }
    let scope = match crate::search_scope::SearchScope::parse(form.search_scope.as_deref()) {
        Ok(scope) => scope,
        Err(message) => {
            return Html(format!(
                "<div class=\"alert alert-error\" role=\"status\" data-scope-rejected><span data-i18n=\"status.invalid_scope\">Invalid scope.</span> <span lang=\"en\">{}</span></div>",
                askama::filters::escape(&message, askama::filters::Html)
                    .map_or_default(|escaped| escaped.to_string())
            ));
        }
    };
    let workbench = WorkbenchId::new(&workbench_id);
    let Some(slot) = store.corpora.resolve(form.corpus.as_deref()) else {
        return Html(
            "<div class=\"alert alert-error\" role=\"status\" data-i18n=\"corpus.unavailable\">Corpus unavailable.</div>"
                .to_string(),
        );
    };
    slot.runtime.start_or_observe().await;
    let compounds = if form.derive_compounds == Some(true) {
        let category = if form.compound_category.as_deref() == Some("source") {
            CompoundCategory::SourceCategories
        } else {
            CompoundCategory::Compound
        };
        Compounds::Derive(category, form.compound_length.unwrap_or_default())
    } else {
        Compounds::Off
    };
    if let Err(error) = store
        .coordinators
        .accept_revision(
            workbench.clone(),
            slot,
            RevisionRequest {
                source: form.pattern.into(),
                pattern: None,
                index_results: form.retained.unwrap_or_default() == 0
                    || form.index_results.unwrap_or(false),
                cache_namespace: None,
                expected_analysis_identity: None,
                expected_vectors_blake3: None,
                retained: form.retained.filter(|n| *n != 0),
                run_options: RunOptions {
                    compounds,
                    document_reach: form.document_reach.unwrap_or(false),
                    policy_drops: form.policy_drops.unwrap_or(false),
                    overlaps: overlaps_of_form(form.overlaps.as_deref()),
                },
                search_scope: scope,
            },
        )
        .await
    {
        return Html(
            match error {
                AdmitError::CorpusConflict => CORPUS_CONFLICT_ALERT,
                AdmitError::RegistryFull => REGISTRY_FULL_ALERT,
            }
            .to_string(),
        );
    }
    let view = store.coordinators.snapshot(&workbench).await;
    let status = project_revision_status(view.as_ref());

    StreamContainer {
        request_id: &workbench_id,
        status: &status,
    }
    .render().map_or_else(|_| Html("<div class=\"alert alert-error\" role=\"status\">Unable to render results. Please retry.</div>".to_string()), Html)
}
