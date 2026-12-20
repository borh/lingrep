use axum::{
    Router,
    extract::{Path, State},
    response::{Html, IntoResponse, Response},
    routing::post,
};

use crate::revision::{RevisionId, WorkbenchId};
use crate::state::RequestStore;

#[derive(Debug, Default, PartialEq, Eq)]
struct SectionSelection {
    submitted: Option<String>,
    axis: Option<String>,
    pattern_filter: Option<String>,
    group_patterns_by: Option<String>,
    section: Vec<String>,
    distance: Option<String>,
    cluster_minimum: Option<String>,
    min_samples: Option<String>,
    cluster_size: Option<String>,
    method: Option<String>,
    leaf: bool,
    selection_action: Option<String>,
    contrast_reference: Option<String>,
    contrast_comparison: Option<String>,
    contrast_order: Option<String>,
}

impl SectionSelection {
    /// Reads the `application/x-www-form-urlencoded` body as the pair list it
    /// is. The scope form repeats `section` once per checked label, which a
    /// struct deserialization of the body rejects.
    fn parse(body: &str) -> Result<Self, serde_urlencoded::de::Error> {
        let pairs = serde_urlencoded::from_str::<Vec<(String, String)>>(body)?;
        let mut selection = Self::default();
        for (key, value) in pairs {
            match key.as_str() {
                "pattern_filter" => selection.pattern_filter = Some(value),
                "group_patterns_by" => selection.group_patterns_by = Some(value),
                "axis" => selection.axis = Some(value),
                "submitted" => selection.submitted = Some(value),
                "section" => selection.section.push(value),
                "distance" => selection.distance = Some(value),
                "cluster_minimum" => selection.cluster_minimum = Some(value),
                "min_samples" => selection.min_samples = Some(value),
                "cluster_size" => selection.cluster_size = Some(value),
                "leaf" => selection.leaf = value == "true",
                "method" => selection.method = Some(value),
                "selection_action" => selection.selection_action = Some(value),
                "contrast_reference" => selection.contrast_reference = Some(value),
                "contrast_comparison" => selection.contrast_comparison = Some(value),
                "contrast_order" => selection.contrast_order = Some(value),
                _ => {}
            }
        }
        Ok(selection)
    }
}

pub fn routes() -> Router<RequestStore> {
    Router::new()
        .route(
            "/section-analysis/{workbench_id}/{revision}",
            post(section_analysis).get(axes),
        )
        .route("/stylometry/{workbench_id}/{revision}", post(stylometry))
}

async fn stylometry(
    State(store): State<RequestStore>,
    Path((id, revision)): Path<(String, u64)>,
    axum::Form(settings): axum::Form<crate::result_index::stylometry::Settings>,
) -> Response {
    let (snapshot, _, ready, _) =
        match super::bound_inspector(&store, &WorkbenchId::new(&id), RevisionId(revision)).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    if let Some(index) = &snapshot.result_index
        && snapshot.documents.is_some()
        && snapshot.oversized_omissions.is_none()
    {
        let permit = store.coordinators.acquire_reading_permit().await;
        match index
            .stylometry(&snapshot, ready.artifact, settings, permit)
            .await
        {
            Ok(report) => return Html(report).into_response(),
            Err(error) => tracing::warn!(%error,"Stylometry unavailable"),
        }
    }
    Html(include_str!("../../templates/partials/style_error.html")).into_response()
}

const EMPTY: &str = r#"<div id="section-analysis" data-section-analysis><p data-i18n="results.axis_empty">No values in the current scope.</p></div>"#;

fn unavailable() -> Response {
    Html(include_str!("../../templates/partials/axis_error.html")).into_response()
}

async fn axes(
    State(store): State<RequestStore>,
    Path((id, revision)): Path<(String, u64)>,
) -> Response {
    use askama::Template;
    #[derive(Template)]
    #[template(path = "partials/analysis_axis.html")]
    struct Axes<'a> {
        fields: &'a [crate::question_corpus::Field],
        sections: bool,
    }
    let (snapshot, _, ready, _) =
        match super::bound_inspector(&store, &WorkbenchId::new(&id), RevisionId(revision)).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    let Ok(view) = ready.provenance().await else {
        return Html("").into_response();
    };
    let Ok(Ok(summary)) = crate::question_corpus::load_metadata_summary(&store, &ready, view).await
    else {
        return Html("").into_response();
    };
    let sections =
        !crate::section_analysis::available_section_labels(&snapshot.sections).is_empty();
    Html(
        Axes {
            fields: &summary.fields,
            sections,
        }
        .render()
        .unwrap_or_default(),
    )
    .into_response()
}

async fn section_analysis(
    State(store): State<RequestStore>,
    Path((workbench_id, revision)): Path<(String, u64)>,
    body: String,
) -> Response {
    let Ok(selection) = SectionSelection::parse(&body) else {
        return axum::http::StatusCode::BAD_REQUEST.into_response();
    };
    let workbench = WorkbenchId::new(&workbench_id);
    let (snapshot, _, ready, _) =
        match super::bound_inspector(&store, &workbench, RevisionId(revision)).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    let axis = selection.axis.as_deref().filter(|s| !s.is_empty());
    let grouped = if let Some(field) = axis {
        let Some(index) = &snapshot.result_index else {
            return unavailable();
        };
        let Ok(view) = ready.provenance().await else {
            return unavailable();
        };
        let _permit = store.coordinators.acquire_reading_permit().await;
        match index.document_groups(&view, &snapshot, field).await {
            Ok(tally) => Some(tally),
            Err(reason) => {
                tracing::warn!(reason, "Document grouping unavailable");
                return unavailable();
            }
        }
    } else {
        None
    };
    let sections = grouped.as_deref().unwrap_or(&snapshot.sections);
    let metadata = match lingrep_core::fsm::metadata_projection::PatternMetadataSelection::parse(
        selection
            .pattern_filter
            .as_deref()
            .filter(|value| !value.is_empty()),
        selection
            .group_patterns_by
            .as_deref()
            .filter(|value| !value.is_empty()),
    ) {
        Ok(metadata) => metadata,
        Err(message) => return (axum::http::StatusCode::BAD_REQUEST, message).into_response(),
    };
    let submitted = selection.submitted.as_deref() == Some("1");
    let selected = if axis.is_some() && !submitted {
        Some(
            crate::section_analysis::available_section_labels(sections)
                .into_iter()
                .take(crate::section_comparison::COMPARISON_SECTION_LIMIT)
                .collect(),
        )
    } else if submitted {
        match selection.selection_action.as_deref() {
            Some("imrad") => Some(crate::section_analysis::imrad_section_labels(sections)),
            Some("all") => Some(crate::section_analysis::available_section_labels(sections)),
            Some("none") => Some(Vec::new()),
            _ => Some(selection.section),
        }
    } else {
        None
    };
    let mut cluster = if submitted || selection.method.is_some() {
        crate::section_dendrogram::ClusterOptions::from_form(
            selection.distance.as_deref(),
            selection.cluster_minimum.as_deref(),
        )
    } else {
        crate::section_dendrogram::ClusterOptions::default()
    };
    if selection.method.as_deref() == Some("hdbscan") {
        let parameter = |raw: Option<String>, default: usize, min| {
            raw.and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(default)
                .clamp(min, 256)
        };
        cluster.density = Some(crate::section_dendrogram::DensityOptions {
            leaf: selection.leaf,
            size: parameter(selection.cluster_size, 3, 2),
            samples: parameter(selection.min_samples, 2, 1),
        });
    }
    let contrast = crate::section_contrast::ContrastSelection::from_form(
        selection.contrast_reference,
        selection.contrast_comparison,
        selection.contrast_order.as_deref(),
    );
    let analysis = match crate::section_analysis::render_metadata(
        (&snapshot, sections),
        &workbench_id,
        selected.as_deref(),
        cluster,
        &contrast,
        &metadata,
    ) {
        Ok(analysis) => analysis,
        Err(error) => {
            return Html(crate::section_analysis::render_metadata_error(
                (&snapshot, sections),
                &workbench_id,
                selected.as_deref(),
                cluster,
                &contrast,
                &metadata,
                &error,
            ))
            .into_response();
        }
    }
    .map_or_else(|| EMPTY.to_owned(), |fragment| fragment.to_string());
    Html(analysis).into_response()
}

#[cfg(test)]
mod tests {
    use super::SectionSelection;

    #[test]
    fn metadata_selection_decodes_exact_values_and_group_keys() {
        let selection = SectionSelection::parse(
            "submitted=1&pattern_filter=aspect%3Dperfect%3Dresult&group_patterns_by=aspect",
        )
        .unwrap();
        assert_eq!(
            selection.pattern_filter.as_deref(),
            Some("aspect=perfect=result")
        );
        assert_eq!(selection.group_patterns_by.as_deref(), Some("aspect"));
    }

    #[test]
    fn a_repeated_section_field_is_read_as_the_checked_labels() {
        let selection = SectionSelection::parse(
            "submitted=1&section=methods&section=results&distance=cosine&contrast_reference=methods&contrast_comparison=results&contrast_order=name-asc",
        )
        .expect("a browser-encoded form body parses");
        assert_eq!(
            selection,
            SectionSelection {
                axis: None,
                submitted: Some("1".into()),
                pattern_filter: None,
                group_patterns_by: None,
                section: vec!["methods".into(), "results".into()],
                distance: Some("cosine".into()),
                cluster_minimum: None,
                min_samples: None,
                cluster_size: None,
                method: None,
                leaf: false,
                selection_action: None,
                contrast_reference: Some("methods".into()),
                contrast_comparison: Some("results".into()),
                contrast_order: Some("name-asc".into()),
            }
        );
    }

    #[test]
    fn the_clustering_minimum_is_at_least_one_and_defaults_to_one() {
        use crate::section_dendrogram::ClusterOptions;
        let minimum = |value| ClusterOptions::from_form(None, value).minimum_occurrences;
        assert_eq!(minimum(Some("25")), 25);
        assert_eq!(minimum(Some("0")), 1);
        assert_eq!(minimum(Some("")), 1);
        assert_eq!(minimum(Some("many")), 1);
        assert_eq!(minimum(None), 1);
    }

    #[test]
    fn a_cleared_scope_sends_no_section_field_and_decodes_percent_escapes() {
        let selection = SectionSelection::parse(
            "submitted=1&selection_action=none&distance=jensen-shannon&section=%E6%96%B9%E6%B3%95",
        )
        .expect("parses");
        assert_eq!(selection.selection_action.as_deref(), Some("none"));
        assert_eq!(selection.section, ["方法"]);
    }
}
