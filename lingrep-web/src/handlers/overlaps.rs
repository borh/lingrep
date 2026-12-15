use lingrep_core::corpus::document_relations::DocumentLinkRequirements;

use std::{collections::HashMap, sync::Arc};

use axum::response::{IntoResponse, Response};
use lingrep_core::corpus::conllu::EnhancedNodeId;
use lingrep_core::execution::{BoundSentenceInput, SentenceAdmission};
use lingrep_core::execution::{
    ExecutionBatch, ExecutionLimits, SentenceBatchSource, TokenizedAdmission, explain_in_windows,
};
use lingrep_core::fsm::{BoundCatalog, CompiledCatalog, SentenceExplanation};

use crate::{
    corpus_runtime::ReadyCorpus,
    inspection::OverlapCandidate,
    search_scope::BoundScope,
    snapshot::{CompletedSnapshot, MatchRef, PatternKey},
    state::RequestStore,
};

#[allow(clippy::result_large_err)]
pub(super) async fn inspect(
    store: &RequestStore,
    ready: &ReadyCorpus,
    snapshot: Arc<CompletedSnapshot>,
    key: PatternKey,
    refs: &[&MatchRef],
) -> Result<Vec<Vec<OverlapCandidate>>, Response> {
    let Some(pattern) = snapshot.pattern(key) else {
        return Err(super::inspection_response(
            super::EndpointInspectionError::UnknownPattern,
        ));
    };
    if pattern.components().is_some() || refs.is_empty() {
        return Ok(vec![Vec::new(); refs.len()]);
    }
    let name = pattern.name.clone();
    let references = refs
        .iter()
        .map(|reference| (reference.sentence_index, reference.span.clone()))
        .collect::<Vec<_>>();
    let ready = ready.clone();
    let permit = store.coordinators.acquire_scan_permit().await;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let windows = ScanWindows::for_snapshot(&snapshot, &ready)?;
        let mut explanations = HashMap::new();
        references
            .into_iter()
            .map(|(sentence_index, span)| {
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    explanations.entry(sentence_index)
                {
                    let explanation = windows.explain(sentence_index)?;
                    entry.insert(explanation);
                }
                Ok(crate::inspection::overlapping_candidates(
                    &explanations[&sentence_index],
                    &name,
                    span,
                ))
            })
            .collect()
    })
    .await
    .map_err(super::server_error)?
}

#[derive(Default)]
pub(super) struct HitEvidence {
    pub overlaps: Vec<OverlapCandidate>,
    pub routes: Option<Vec<Vec<RouteStep>>>,
}

pub(super) struct RouteStep {
    pub node: EnhancedNodeId,
    pub edge: Option<String>,
}

fn label_route(
    nodes: Vec<EnhancedNodeId>,
    input: &BoundSentenceInput,
    basic: bool,
) -> Vec<RouteStep> {
    use lingrep_core::token_match::{AttributeKey, TokenSequence};
    let head = AttributeKey::new("dep.head").expect("canonical head");
    let rel = AttributeKey::new("dep.rel").expect("canonical relation");
    let words = input.words();
    let edge = |from, to| {
        let (EnhancedNodeId::Word { token_index: a }, EnhancedNodeId::Word { token_index: b }) =
            (from, to)
        else {
            return None;
        };
        let parent = |i| words.scalar_key(i, &head)?.parse::<usize>().ok();
        if parent(a) == Some(b + 1) {
            Some(format!("← {}", words.scalar_key(a, &rel)?))
        } else if parent(b) == Some(a + 1) {
            Some(format!("{} →", words.scalar_key(b, &rel)?))
        } else {
            None
        }
    };
    nodes
        .iter()
        .enumerate()
        .map(|(i, &node)| RouteStep {
            node,
            edge: if basic && i > 0 {
                edge(nodes[i - 1], node)
            } else {
                None
            },
        })
        .collect()
}

fn retained(
    snapshot: &CompletedSnapshot,
    reference: &MatchRef,
    name: &str,
    published: &lingrep_core::fsm::Match,
) -> bool {
    published.pattern == name
        && published.start == reference.span.start
        && published.end == reference.span.end
        && match (&published.lexical, &reference.lexical) {
            (None, None) => true,
            (Some(actual), Some(saved)) => {
                actual.term == saved.term
                    && actual
                        .matched_by
                        .iter()
                        .map(lingrep_core::token_match::AttributeKey::pattern_key)
                        .eq(saved.matched_by.iter().map(String::as_str))
            }
            _ => false,
        }
        && published.graph_bindings == reference.graph_bindings
        && published.interpretations == reference.interpretations
        && published.captures.len() == reference.captures.len()
        && published
            .captures
            .iter()
            .zip(&reference.captures)
            .all(|(cap, saved)| {
                cap.start == saved.span.start
                    && cap.end == saved.span.end
                    && snapshot.capture(saved.capture_key).is_some_and(|desc| {
                        desc.pattern_key == reference.pattern_key
                            && cap.name == desc.name
                            && cap.path == desc.path
                    })
            })
}

pub(super) async fn inspect_hit(
    store: &RequestStore,
    ready: &ReadyCorpus,
    snapshot: Arc<CompletedSnapshot>,
    reference: &MatchRef,
) -> Result<HitEvidence, Response> {
    let pattern = snapshot.pattern(reference.pattern_key).ok_or_else(|| {
        super::inspection_response(super::EndpointInspectionError::UnknownPattern)
    })?;
    if pattern.components().is_some() {
        return Ok(HitEvidence {
            routes: Some(vec![]),
            ..Default::default()
        });
    }
    let name = pattern.name.clone();
    let reference = reference.clone();
    let ready = ready.clone();
    let permit = store.coordinators.acquire_scan_permit().await;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let windows = ScanWindows::for_snapshot(&snapshot, &ready)?;
        let (explanation, input) = windows.explain_limited(reference.sentence_index, None)?;
        let selected = explanation.candidates.iter().find(|c| {
            c.published
                .as_ref()
                .is_some_and(|m| retained(&snapshot, &reference, &name, m))
        });
        const MAX_ROUTE_NODES: usize = 512;
        let routes = match selected {
            Some(candidate) => windows
                .bound
                .dependency_routes(&input, &candidate.raw)
                .ok()
                .filter(|routes| routes.iter().map(Vec::len).sum::<usize>() <= MAX_ROUTE_NODES),
            None => Some(Vec::new()),
        };
        Ok(HitEvidence {
            overlaps: crate::inspection::overlapping_candidates(
                &explanation,
                &name,
                reference.span,
            ),
            routes: routes.map(|paths| {
                paths
                    .into_iter()
                    .map(|nodes| {
                        label_route(nodes, &input, !windows.bound.requires_enhanced_graph())
                    })
                    .collect()
            }),
        })
    })
    .await
    .map_err(super::server_error)?
}

pub(super) fn explain_sample(
    catalog: &CompiledCatalog,
    ready: &ReadyCorpus,
    admission: &SentenceAdmission,
    ordinal: u64,
) -> Result<SentenceExplanation, &'static str> {
    let failure = |_| "Could not inspect the stored sentence or its surrounding context.";
    let windows = ScanWindows::new(catalog, ready, admission).map_err(failure)?;
    windows
        .explain_limited(ordinal, Some(8 * 1024 * 1024))
        .map(|(explanation, _)| explanation)
        .map_err(failure)
}

struct ScanWindows {
    bound: BoundCatalog,
    ready: ReadyCorpus,
    admission: SentenceAdmission,
    provenance: Arc<lingrep_corpus::ProvenanceView>,
    division_kinds: Vec<compact_str::CompactString>,
    document_relations: DocumentLinkRequirements,
    scoped: bool,
}

impl ScanWindows {
    #[allow(clippy::result_large_err)]
    fn for_snapshot(snapshot: &CompletedSnapshot, ready: &ReadyCorpus) -> Result<Self, Response> {
        let compiled =
            crate::patterns::compile_web_pattern(&snapshot.source).map_err(super::server_error)?;
        Self::new(
            &compiled
                .matcher
                .with_overlaps(snapshot.run_options.overlaps),
            ready,
            &snapshot.admission,
        )
    }

    #[allow(clippy::result_large_err)]
    fn new(
        catalog: &CompiledCatalog,
        ready: &ReadyCorpus,
        admission: &SentenceAdmission,
    ) -> Result<Self, Response> {
        let corrupt =
            || super::inspection_response(super::EndpointInspectionError::CacheCorruption);
        let schema = ready.artifact.token_schema().map_err(|_| corrupt())?;
        let bound = catalog
            .bind_with_projection(&schema, catalog.execution_attributes())
            .map_err(|_| corrupt())?;
        let provenance = tokio::runtime::Handle::current()
            .block_on(ready.provenance())
            .map_err(|_| corrupt())?;
        Ok(Self {
            bound,
            ready: ready.clone(),
            admission: admission.clone(),
            provenance,
            division_kinds: catalog.lookaround_division_kinds(),
            document_relations: catalog.document_link_requirements(),
            scoped: !catalog.lookaround_reach().is_empty(),
        })
    }

    #[allow(clippy::result_large_err)]
    fn explain(&self, ordinal: u64) -> Result<SentenceExplanation, Response> {
        self.explain_limited(ordinal, None)
            .map(|(explanation, _)| explanation)
    }

    #[allow(clippy::result_large_err)]
    fn explain_limited(
        &self,
        ordinal: u64,
        byte_limit: Option<usize>,
    ) -> Result<(SentenceExplanation, BoundSentenceInput), Response> {
        let corrupt =
            || super::inspection_response(super::EndpointInspectionError::CacheCorruption);
        let count = self.ready.artifact.sentence_count();
        let mut limits = ExecutionLimits::default();
        if let Some(limit) = byte_limit {
            limits.max_tokenized_bytes = limit;
        }
        let mut margin: u64 = if self.scoped { 4 } else { 0 };
        let admission = if byte_limit.is_some() {
            TokenizedAdmission::Fail
        } else {
            TokenizedAdmission::Omit
        };
        loop {
            let range =
                ordinal.saturating_sub(margin)..ordinal.saturating_add(margin + 1).min(count);
            let mut source = BoundScope::new(self.admission.clone(), Arc::clone(&self.provenance))
                .open_source(
                    &self.ready.artifact,
                    self.bound.projection(),
                    self.division_kinds.clone(),
                    self.document_relations,
                    Arc::clone(&self.ready.pool),
                )
                .map_err(|_| corrupt())?
                .with_ordinal_range(range.clone())
                .with_tokenized_admission(admission);
            let (mut locations, mut inputs) = (Vec::new(), Vec::new());
            let mut resident = 0usize;
            while let Some(batch) = source.next_batch(&limits).map_err(|_| corrupt())? {
                let ExecutionBatch::BoundTokenized { sentences, .. } = batch else {
                    return Err(corrupt());
                };
                for sentence in sentences {
                    if let Some(limit) = byte_limit {
                        resident = sentence
                            .value
                            .resident_bytes()
                            .and_then(|bytes| resident.checked_add(bytes))
                            .filter(|bytes| *bytes <= limit)
                            .ok_or_else(corrupt)?;
                    }
                    locations.push(sentence.location);
                    inputs.push(sentence.value);
                }
            }
            let Some(target) = locations
                .iter()
                .position(|location| location.corpus_sentence_ordinal == ordinal)
            else {
                return Err(super::invalid_provenance_response());
            };
            let explanation = explain_in_windows(
                &self.bound,
                &locations,
                &inputs,
                target,
                range.start > 0,
                range.end < count,
            )
            .map_err(|error| match error {
                lingrep_core::fsm::BoundExplanationError::Bound(
                    lingrep_core::fsm::BoundExecutionError::Resource(error),
                ) => resource_error(error),
                other => super::server_error(other),
            })?;
            if let Some(explanation) = explanation {
                return Ok((explanation, inputs.swap_remove(target)));
            }
            if byte_limit.is_some() && margin >= 512 {
                return Err(corrupt());
            }
            margin = margin.saturating_mul(2);
        }
    }
}

fn resource_error(error: lingrep_core::fsm::MatchResourceError) -> Response {
    let (code, message) = match &error {
        lingrep_core::fsm::MatchResourceError::InterpretationReplay { .. } => {
            ("interpretation_replay", error.to_string())
        }
        lingrep_core::fsm::MatchResourceError::Cancelled => ("cancelled", error.to_string()),
        lingrep_core::fsm::MatchResourceError::Sentence { resource, .. }
            if resource.starts_with("interpretation") =>
        {
            ("interpretation_limit", error.to_string())
        }
        lingrep_core::fsm::MatchResourceError::Sentence { .. } => {
            ("graph_assignment_limit", error.to_string())
        }
        lingrep_core::fsm::MatchResourceError::BatchOutput { .. } => (
            "match_batch_too_large",
            format!("{error} Narrow the pattern to produce fewer matches in one sentence."),
        ),
    };
    (
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        axum::Json(serde_json::json!({
            "error": message,
            "code": code,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn batch_output_response_has_a_distinct_code_and_pattern_remedy() {
        let response = super::resource_error(lingrep_core::fsm::MatchResourceError::BatchOutput {
            limit: 1024,
        });
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        );
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "match_batch_too_large");
        let message = body["error"].as_str().unwrap();
        assert!(message.contains("1024"));
        assert!(message.contains("Narrow the pattern"));
        assert!(!message.contains("ordering constraint"));
    }

    #[tokio::test]
    async fn graph_resource_response_preserves_the_pattern_and_remedy() {
        let response = super::resource_error(lingrep_core::fsm::MatchResourceError::Sentence {
            pattern: "connected".into(),
            resource: "graph assignments",
            limit: 65_536,
        });
        assert_eq!(
            response.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        );
        let body = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "graph_assignment_limit");
        assert!(body["error"].as_str().unwrap().contains("connected"));
        assert!(
            body["error"]
                .as_str()
                .unwrap()
                .contains("ordering constraint")
        );
    }
}
