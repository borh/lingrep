mod page;
use axum::{
    Router,
    extract::{Path, State},
    response::Response,
    routing::get,
};
use std::sync::Arc;

use crate::inspection::{MatchInspection, TokenRole};
use crate::pattern_detail::{PatternDetailProjection, RetainedHitText};
use crate::provenance_view::HitProvenance;
use crate::provenance_view::section_labels;
use crate::revision::{RevisionId, WorkbenchId};
use crate::snapshot::{CompletedSnapshot, PatternDescriptor, PatternKey};
use crate::state::RequestStore;
use crate::templates::{
    HitDetailFragment, KwicTokenData, PatternDefinitionView, PatternDetailFragment, format_count,
};
use lingrep_core::corpus::SentenceId;

use super::EndpointInspectionError;

pub fn routes() -> Router<RequestStore> {
    Router::new()
        .merge(super::reading::routes())
        .merge(super::published_overlaps::routes())
        .route(
            "/pattern-detail/{workbench_id}/{revision}/{pattern_key}",
            get(pattern_detail)
                .post(pattern_detail)
                .layer(axum::Extension(page::Cache::default())),
        )
        .route(
            "/hit-detail/{workbench_id}/{revision}/{pattern_key}/{reference_ordinal}",
            get(hit_detail),
        )
}

async fn hit_detail(
    State(store): State<RequestStore>,
    Path((workbench_id, revision, pattern_key, reference_ordinal)): Path<(
        String,
        u64,
        usize,
        usize,
    )>,
) -> Response {
    let workbench = WorkbenchId::new(&workbench_id);
    let (snapshot, inspector, ready, runtime) =
        match super::bound_inspector(&store, &workbench, RevisionId(revision)).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    let provenance = super::BoundProvenance::open_or_degrade(&ready).await;
    let Some(key) = PatternKey::new(pattern_key) else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    let reference = &match inspector.reference(key, reference_ordinal).await {
        Ok(reference) => reference,
        Err(error) => return super::inspection_response(error.into()),
    };
    let view = match super::inspect_reference(&runtime, &ready, &inspector, reference).await {
        Ok(view) => view,
        Err(response) => return response,
    };
    let provenance_view = super::read_provenance(
        provenance.as_ref(),
        &[SentenceId::new(reference.sentence_index)],
    )
    .await
    .into_iter()
    .next()
    .flatten()
    .map(|sentence| HitProvenance::from_sentence(&sentence));
    let evidence = match super::overlaps::inspect_hit(
        &store,
        &ready,
        std::sync::Arc::clone(&snapshot),
        reference,
    )
    .await
    {
        Ok(evidence) => evidence,
        Err(response) => return response,
    };
    let corpus = store
        .corpora
        .iter()
        .find(|(_, slot)| std::sync::Arc::ptr_eq(&slot.runtime, &runtime))
        .map(|(name, _)| name.as_str());
    let tree = super::exploration::stored_tree(&ready, &inspector, reference.sentence_index).await;
    render_hit_detail(
        tree,
        ready.language(),
        &workbench_id,
        revision,
        pattern_key,
        reference_ordinal,
        &view,
        reference,
        provenance_view,
        evidence,
        format!(
            "{}.{}.{}",
            reference.sentence_index, reference.span.start, reference.span.end
        ),
        debug_href(corpus, &workbench_id, revision, reference.sentence_index),
    )
}

/// The `/sample` address for `sentence` of `corpus`, seeded with the pattern
/// of `revision`. Without `corpus` the page reads the default corpus.
fn debug_href(corpus: Option<&str>, workbench_id: &str, revision: u64, sentence: u64) -> String {
    super::sample::debug_href(corpus, Some((workbench_id, revision)), sentence)
}

fn render_hit_detail(
    tree: Option<String>,
    lang: &str,
    workbench_id: &str,
    revision: u64,
    pattern_key: usize,
    reference_ordinal: usize,
    inspection: &MatchInspection,
    reference: &crate::snapshot::MatchRef,
    provenance: Option<HitProvenance>,
    evidence: super::overlaps::HitEvidence,
    read: String,
    debug_href: String,
) -> Response {
    let fragment = HitDetailFragment {
        tree,
        dependency: crate::graph_binding_view::DependencyView::new(
            reference.basic_dependency.as_deref(),
            &reference.graph_bindings,
            reference.span.clone(),
            |index| {
                inspection
                    .tokens
                    .iter()
                    .find(|token| token.sentence_index == index)
                    .and_then(|token| token.summary.orth.as_ref())
                    .map_or_default(ToString::to_string)
            },
        ),
        lang,
        routes: evidence.routes.map(|routes| {
            routes
                .into_iter()
                .map(|route| {
                    route
                        .into_iter()
                        .map(|node| route_node(inspection, node))
                        .collect()
                })
                .collect()
        }),
        overlaps: evidence.overlaps,
        reference_ordinal,
        workbench_id,
        revision,
        pattern_key,
        id_prefix: format!("hit-capture-{pattern_key}-{reference_ordinal}"),
        tokens: inspection.tokens.iter().map(token_data).collect(),
        captures: &inspection.captures,
        interpretations: &reference.interpretations,
        graph_bindings: reference
            .graph_bindings
            .iter()
            .map(crate::graph_binding_view::GraphBindingView)
            .collect(),
        provenance,
        read,
        debug_href,
    };
    super::render_or_500(fragment)
}

fn route_node(
    inspection: &MatchInspection,
    step: super::overlaps::RouteStep,
) -> crate::templates::RouteNode {
    use lingrep_core::corpus::conllu::EnhancedNodeId;
    let node = step.node;
    let text = match node {
        EnhancedNodeId::Word { token_index } => {
            let mut chars = inspection
                .tokens
                .get(token_index)
                .and_then(|token| token.summary.orth.as_deref())
                .filter(|word| !word.is_empty())
                .unwrap_or("—")
                .chars();
            let mut label: String = chars.by_ref().take(64).collect();
            if chars.next().is_some() {
                label.push('…');
            }
            label
        }
        EnhancedNodeId::Empty { .. } => String::new(),
    };
    crate::templates::RouteNode {
        edge: step.edge,
        id: node.spelling(),
        text,
    }
}

pub(super) fn token_data(token: &crate::inspection::InspectedToken) -> KwicTokenData {
    KwicTokenData {
        index: token.sentence_index,
        is_match: token.role == TokenRole::Match,
        orth: token.summary.orth.as_deref().unwrap_or_default().to_owned(),
        lemma: token
            .summary
            .lemma
            .as_deref()
            .unwrap_or_default()
            .to_owned(),
        pos: token.summary.pos.as_deref().unwrap_or_default().to_owned(),
        cform: token
            .summary
            .cform
            .as_deref()
            .unwrap_or_default()
            .to_owned(),
    }
}

struct Context {
    snapshot: Arc<CompletedSnapshot>,
    key: PatternKey,
    runtime: Arc<super::CorpusRuntime>,
    ready: super::ReadyCorpus,
    inspector: crate::inspection::SnapshotInspector,
    provenance: Option<super::BoundProvenance>,
}

impl Context {
    async fn text(
        &self,
        refs: &[&crate::snapshot::MatchRef],
    ) -> Result<Vec<RetainedHitText>, Response> {
        let sentences =
            match super::decode_refs(&self.runtime, &self.ready, &self.inspector, refs).await {
                Ok(values) => values,
                Err(response) => return Err(response),
            };
        let sentence_ids = refs
            .iter()
            .map(|reference| SentenceId::new(reference.sentence_index))
            .collect::<Vec<_>>();
        let provenance_page = super::read_provenance(self.provenance.as_ref(), &sentence_ids).await;
        let mut hits = Vec::with_capacity(refs.len());
        for (reference_ordinal, (reference, provenance)) in
            refs.iter().zip(provenance_page).enumerate()
        {
            let Some(tokens) = sentences.get(&reference.sentence_index) else {
                return Err(super::invalid_provenance_response());
            };
            let Ok((left, key, right)) = self.inspector.reference_text(tokens, reference) else {
                return Err(super::invalid_provenance_response());
            };
            hits.push(RetainedHitText {
                reference_ordinal,
                left,
                key,
                right,
                section_labels: provenance.map_or_else(
                    || Box::<[String]>::from([]),
                    |sentence| section_labels(&sentence.active_regions),
                ),
                in_chain: reference.in_chain,
            });
        }

        Ok(hits)
    }
}

async fn pattern_detail(
    State(store): State<RequestStore>,
    Path((workbench_id, revision, pattern_key)): Path<(String, u64, usize)>,
    axum::Extension(cache): axum::Extension<page::Cache>,
    axum::Form(query): axum::Form<page::Query>,
) -> Response {
    if query.page.is_some() && !matches!(query.size, 50 | 100 | 250 | 500 | 1000) {
        return axum::response::IntoResponse::into_response(axum::http::StatusCode::BAD_REQUEST);
    }
    let workbench = WorkbenchId::new(&workbench_id);
    let (snapshot, inspector, ready, runtime) =
        match super::bound_inspector(&store, &workbench, RevisionId(revision)).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    let Some(key) = PatternKey::new(pattern_key) else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    let page_only = query.page.is_some();
    let provenance = super::BoundProvenance::open_or_degrade(&ready).await;
    let context = Context {
        snapshot,
        key,
        runtime,
        ready,
        inspector,
        provenance,
    };
    let Context {
        snapshot, ready, ..
    } = &context;
    let Some(pattern) = snapshot.pattern(key) else {
        return super::inspection_response(EndpointInspectionError::UnknownPattern);
    };
    if query.download && snapshot.result_index.is_none() {
        return axum::response::IntoResponse::into_response(axum::http::StatusCode::BAD_REQUEST);
    }
    let indexed = if let Some(index) = &snapshot.result_index {
        let _permit = store.coordinators.acquire_reading_permit().await;
        if page_only || query.download {
            return match query
                .indexed(context, &store, &workbench_id, revision)
                .await
            {
                Ok(response) | Err(response) => response,
            };
        }
        match index
            .at_rank(key, 0, crate::pattern_detail::FIRST_PAGE)
            .await
        {
            Ok(rows) => Some(rows),
            Err(error) => return super::server_error(error),
        }
    } else {
        None
    };
    let render_page = |rows: Arc<page::Rows>| {
        let lang = ready.language().to_owned();
        let id = workbench_id.clone();
        let coordinators = store.coordinators.clone();
        async move {
            let permit = coordinators.acquire_reading_permit().await;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                query.render(&rows, &id, revision, pattern_key, &lang)
            })
            .await
            .unwrap_or_else(|_| {
                axum::response::IntoResponse::into_response(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                )
            })
        }
    };
    if page_only && let Some(rows) = cache.get(snapshot, key) {
        return render_page(rows).await;
    }
    let refs: Vec<_> = match &indexed {
        Some(rows) => rows.iter().map(|row| &row.reference).collect(),
        None => snapshot
            .match_refs
            .iter()
            .filter(|reference| reference.pattern_key == key)
            .collect(),
    };
    let hits = match context.text(&refs).await {
        Ok(hits) => hits,
        Err(response) => return response,
    };
    let mut projection = PatternDetailProjection::new(hits, &snapshot.sections, key);
    let overlaps =
        match super::overlaps::inspect(&store, ready, std::sync::Arc::clone(snapshot), key, &refs)
            .await
        {
            Ok(overlaps) => overlaps,
            Err(response) => return response,
        };
    let mut names = std::collections::BTreeSet::new();
    for (hit, overlaps) in projection.hits.iter_mut().zip(overlaps) {
        hit.has_overlaps = !overlaps.is_empty();
        projection.overlap_hits += usize::from(hit.has_overlaps);
        names.extend(overlaps.into_iter().map(|candidate| candidate.name));
    }
    projection.overlap_names = names.into_iter().collect();
    let remember = |projection: PatternDetailProjection| {
        let rows = Arc::new(page::Rows {
            hits: projection.hits,
            has_sections: projection.has_hit_sections,
        });
        cache.remember(snapshot, key, &rows);
        rows
    };
    if page_only {
        return render_page(remember(projection)).await;
    }
    let definition_snapshot = std::sync::Arc::clone(snapshot);
    let definition = match store
        .coordinators
        .pattern_task(move || {
            definition_snapshot
                .pattern(key)
                .and_then(|pattern| definition_view(&definition_snapshot, pattern))
        })
        .await
    {
        Ok(definition) => definition,
        Err(error) => return super::pattern_task_error(error),
    };
    let fragment = PatternDetailFragment {
        lang: ready.language(),
        pattern_name: &pattern.name,
        definition,
        chains: crate::compound_chains::chain_panel(snapshot, key),
        chained: crate::compound_chains::chain_share(snapshot, key),
        documents: crate::document_reach::document_share(snapshot, key),
        overlap_patterns: (pattern.components().is_none() && snapshot.result_index.is_some()).then(
            || {
                snapshot
                    .patterns
                    .iter()
                    .filter(|other| other.key != key && other.components().is_none())
                    .map(|other| (other.key.index(), other.name.as_str()))
                    .collect()
            },
        ),
        exact_total: pattern.exact_total,
        exact_total_label: format_count(pattern.exact_total),
        indexed: indexed.is_some(),
        retained_count: if indexed.is_some() {
            pattern.exact_total as usize
        } else {
            refs.len()
        },
        projection: &projection,
        workbench_id: &workbench_id,
        revision,
        pattern_key,
    };
    let response = super::render_or_500(fragment);
    remember(projection);
    response
}

/// Resolve the selected pattern against the catalog *this revision ran*.
///
/// `CompletedSnapshot` keeps that source, which is what makes this honest: the
/// definition shown is the one the counts and hits beside it came from, not
/// whatever the editor holds now. An expansion failure yields no band at all —
/// the run compiled, so this can only fail on a defect here, and a reader of
/// finished results has nothing to do with the message either way.
fn definition_view(
    snapshot: &CompletedSnapshot,
    pattern: &PatternDescriptor,
) -> Option<PatternDefinitionView> {
    let expansion = match pattern.components() {
        None => crate::patterns::expand_web_pattern(&snapshot.source, &pattern.name),
        Some(components) => {
            let names = components
                .iter()
                .map(|key| {
                    snapshot
                        .pattern(*key)
                        .map(|component| component.name.as_str())
                })
                .collect::<Option<Vec<_>>>()?;
            crate::patterns::expand_compound_pattern(&snapshot.source, &pattern.name, &names)
        }
    }
    .ok()??;
    let near = crate::patterns::near_tests_of(
        expansion
            .expanded
            .as_deref()
            .unwrap_or(&expansion.declaration),
    )
    .iter()
    .map(near_test_view)
    .collect();
    Some(PatternDefinitionView {
        near,
        declaration: expansion.declaration,
        expanded: expansion.expanded,
        references: expansion.references.into_vec(),
        diagram: expansion
            .diagram
            .map(crate::templates::TrustedFragmentHtml::from_rendered),
    })
}

/// How many of a `near` test's values the Definition tab prints.
const NEAR_VALUES_SHOWN: usize = 40;

fn near_test_view(test: &lingrep_core::fsm::NearTest) -> crate::templates::NearTestView {
    let threshold = test.threshold.to_string();
    crate::templates::NearTestView {
        href: format!(
            "neighbors?{}",
            serde_urlencoded::to_string([("word", test.word.as_str()), ("min", &threshold)])
                .unwrap_or_default()
        ),
        word: test.word.to_string(),
        threshold,
        count: format_count(test.values.len() as u64),
        values: test
            .values
            .iter()
            .take(NEAR_VALUES_SHOWN)
            .map(ToString::to_string)
            .collect(),
        more: test.values.len().saturating_sub(NEAR_VALUES_SHOWN),
    }
}

#[cfg(test)]
mod tests {
    use super::debug_href;

    #[test]
    fn the_debug_link_percent_encodes_its_values() {
        assert_eq!(
            debug_href(Some("default"), "a&b=\"c\" 文#", 3, 7),
            "sample?sentence=7&corpus=default&workbench=a%26b%3D%22c%22+%E6%96%87%23&revision=3"
        );
        assert_eq!(
            debug_href(None, "w", 1, 0),
            "sample?sentence=0&workbench=w&revision=1"
        );
    }
}
