use std::collections::BTreeMap;
use std::sync::LazyLock;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use lingrep_core::corpus::conllu::EnhancedNodeId;
use lingrep_core::execution::{
    CancellationFlag, ExecutionError, MatchSink, PolicySelection, RunOutcome, SentenceLocation,
    SinkControl,
};
use lingrep_core::fsm::{GraphBinding, Match};
use lingrep_core::token_match::{AttributeKey, AttributeValueRef, TokenSequence};
use serde::{Deserialize, Serialize};

use super::export::CancelOnDrop;
use crate::coordinator::{BoundScan, ScanSetupError};
use crate::revision::{RevisionId, WorkbenchId};
use crate::search_scope::BoundScope;
use crate::state::RequestStore;

const MAX_RELATIONS: usize = 512;
const MAX_EXAMPLE_WORDS: usize = 512;
const MAX_EXAMPLE_BYTES: usize = 128 * 1024;
const MAX_TOTAL_EXAMPLE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn routes() -> Router<RequestStore> {
    Router::new().route("/explore/{workbench_id}/{revision}", post(explore))
}

#[derive(Deserialize)]
struct Draft {
    source: String,
    focus: String,
}

#[derive(Serialize, Clone)]
struct ExampleToken {
    text: String,
    lemma: String,
    upos: String,
    head: i64,
    rel: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    attributes: BTreeMap<String, serde_json::Value>,
}

static FIELDS: LazyLock<[AttributeKey; 5]> = LazyLock::new(|| {
    ["surface", "lemma", "upos", "dep.head", "dep.rel"]
        .map(|key| AttributeKey::new(key).expect("canonical dependency attribute"))
});

pub(super) async fn stored_tree(
    ready: &crate::corpus_runtime::ReadyCorpus,
    inspector: &crate::inspection::SnapshotInspector,
    ordinal: u64,
) -> Option<String> {
    let schema = ready.artifact.token_schema().ok()?;
    let [_, _, _, head, relation] = &*FIELDS;
    if !schema.keys().contains(head) || !schema.keys().contains(relation) {
        return None;
    }
    let reader = inspector.reader_clone();
    tokio::task::spawn_blocking(move || {
        let tree = example_tokens(&reader, ordinal, schema.keys())?;
        let json = serde_json::to_string(&tree).ok()?;
        (json.len() <= MAX_EXAMPLE_BYTES).then_some(json)
    })
    .await
    .ok()?
}

fn example_tokens(
    reader: &crate::corpus_runtime::BoundCorpusReader,
    ordinal: u64,
    keys: &[AttributeKey],
) -> Option<Vec<ExampleToken>> {
    let attributes = keys
        .iter()
        .filter(|key| key.as_str() != "dep.enhanced")
        .cloned()
        .collect::<Vec<_>>();
    let words = reader
        .sentence_projection_bounded(ordinal, &attributes, MAX_EXAMPLE_BYTES)
        .ok()??;
    let extra = attributes
        .iter()
        .filter(|key| {
            !FIELDS.contains(key)
                && !crate::conllu_fields::RAW.contains(key)
                && !key.as_str().starts_with("feat.")
        })
        .collect::<Vec<_>>();
    let [surface, lemma, upos, head, rel] = &*FIELDS;
    (0..words.len())
        .map(|id| {
            let parent = words.scalar_key(id, head)?.parse::<usize>().ok()?;
            if parent > words.len() || parent == id + 1 {
                return None;
            }
            Some(ExampleToken {
                text: words.scalar_key(id, surface)?.to_owned(),
                lemma: words.scalar_key(id, lemma).unwrap_or_default().to_owned(),
                upos: words.scalar_key(id, upos).unwrap_or_default().to_owned(),
                head: i64::try_from(parent).ok()? - 1,
                rel: words.scalar_key(id, rel)?.to_owned(),
                attributes: crate::conllu_fields::fields(&words, id)
                    .into_iter()
                    .chain(extra.iter().filter_map(|key| {
                        let value = match words.value_key(id, key)? {
                            AttributeValueRef::Scalar(s) => serde_json::Value::from(s),
                            AttributeValueRef::StringSet(set) if !set.is_empty() => {
                                serde_json::Value::Array(
                                    set.iter()
                                        .map(|s| serde_json::Value::String(s.to_string()))
                                        .collect(),
                                )
                            }
                            _ => return None,
                        };
                        Some((key.as_str().to_owned(), value))
                    }))
                    .collect(),
            })
        })
        .collect()
}

#[derive(Serialize)]
struct Example {
    tokens: Vec<ExampleToken>,
    bindings: BTreeMap<String, usize>,
    next: usize,
}

#[derive(Serialize, Default)]
struct Counts {
    matches: u64,
    starts: u64,
    #[serde(skip)]
    last: Option<(u64, usize)>,
}

impl Counts {
    fn record(&mut self, position: (u64, usize)) {
        self.matches += 1;
        if self.last != Some(position) {
            self.starts += 1;
            self.last = Some(position);
        }
    }
}

#[derive(Serialize, Default)]
struct Continuation {
    #[serde(flatten)]
    counts: Counts,
    example: Option<Example>,
}

#[derive(Serialize)]
struct ResultSet {
    #[serde(flatten)]
    counts: Counts,
    relations: Vec<Relation>,
}

#[derive(Serialize)]
struct Relation {
    relation: String,
    #[serde(flatten)]
    data: Continuation,
}

struct Exploration {
    reader: crate::corpus_runtime::BoundCorpusReader,
    keys: Vec<AttributeKey>,
    focus: String,
    counts: Counts,
    relations: BTreeMap<String, Continuation>,
    example_bytes: usize,
}

impl Exploration {
    fn finish(self) -> ResultSet {
        let mut relations: Vec<_> = self
            .relations
            .into_iter()
            .map(|(relation, data)| Relation { relation, data })
            .collect();
        relations.sort_by_key(|r| std::cmp::Reverse(r.data.counts.starts));
        ResultSet {
            counts: self.counts,
            relations,
        }
    }
}

impl MatchSink for Exploration {
    type Error = ExecutionError;
    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        if matches.is_empty() {
            return Ok(SinkControl::Continue { records_emitted: 0 });
        }
        let [_, _, _, head, rel] = &*FIELDS;
        let mut edges = vec![Vec::new(); sentence.len()];
        for child in 0..sentence.len() {
            let Some(parent) = sentence
                .scalar_key(child, head)
                .and_then(|h| h.parse::<usize>().ok())
                .and_then(|h| h.checked_sub(1))
            else {
                continue;
            };
            let Some(label) = sentence.scalar_key(child, rel) else {
                continue;
            };
            if parent < sentence.len() && parent != child {
                edges[parent].push((label.to_owned(), child));
                edges[child].push((format!("^{label}"), parent));
            }
        }
        let mut example = None;
        let mut bindings = BTreeMap::new();
        for m in matches {
            bindings.clear();
            bindings.insert("start", m.start);
            for binding in &m.graph_bindings {
                if let GraphBinding::Node {
                    name,
                    node: EnhancedNodeId::Word { token_index },
                    ..
                } = binding
                {
                    bindings.insert(name.as_str(), *token_index);
                }
            }
            let position = (location.corpus_sentence_ordinal, m.start);
            self.counts.record(position);
            let Some(neighbors) = bindings
                .get(self.focus.as_str())
                .and_then(|&index| edges.get(index))
            else {
                return Err(ExecutionError::Sink("unknown focus".into()));
            };
            for (relation, next) in neighbors {
                if bindings.values().any(|bound| bound == next) {
                    continue;
                }
                if self.relations.len() >= MAX_RELATIONS && !self.relations.contains_key(relation) {
                    return Err(ExecutionError::SinkLimit(
                        "too many distinct dependency labels".into(),
                    ));
                }
                let entry = self.relations.entry(relation.clone()).or_default();
                entry.counts.record(position);
                if entry.example.is_none()
                    && sentence.len() <= MAX_EXAMPLE_WORDS
                    && self.example_bytes < MAX_TOTAL_EXAMPLE_BYTES
                    && let Some(tokens) = example.get_or_insert_with(|| {
                        example_tokens(&self.reader, location.corpus_sentence_ordinal, &self.keys)
                    })
                {
                    let candidate = Example {
                        tokens: tokens.clone(),
                        bindings: bindings
                            .iter()
                            .map(|(name, &index)| ((*name).to_owned(), index))
                            .collect(),
                        next: *next,
                    };
                    let size = serde_json::to_vec(&candidate)
                        .map_err(|e| ExecutionError::Sink(e.to_string()))?
                        .len();
                    if size <= MAX_EXAMPLE_BYTES
                        && self.example_bytes + size <= MAX_TOTAL_EXAMPLE_BYTES
                    {
                        self.example_bytes += size;
                        entry.example = Some(candidate);
                    }
                }
            }
        }
        Ok(SinkControl::Continue {
            records_emitted: matches.len(),
        })
    }
}

async fn explore(
    State(store): State<RequestStore>,
    Path((id, revision)): Path<(String, u64)>,
    Json(draft): Json<Draft>,
) -> Response {
    let workbench = WorkbenchId::new(id);
    let revision = RevisionId(revision);
    let permit = store.coordinators.acquire_scan_permit().await;
    let (snapshot, inspector, ready, runtime) =
        match super::bound_inspector(&store, &workbench, revision).await {
            Ok(bound) => bound,
            Err(error) => return super::inspection_response(error),
        };
    let Ok(view) = ready.provenance().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let scope = BoundScope::new(snapshot.admission.clone(), view);
    let cancel = CancellationFlag::new();
    let _guard = CancelOnDrop {
        flag: cancel.clone(),
        armed: true,
    };
    let scan_ready = ready.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let compiled = crate::patterns::compile_web_pattern(&draft.source)
            .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
        if compiled.matcher.patterns().len() != 1 {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let matcher = compiled
            .matcher
            .with_overlaps(snapshot.run_options.overlaps);
        let scan = BoundScan::prepare_projecting(
            &matcher,
            &scan_ready.artifact,
            &scan_ready.pool,
            scope,
            &cancel,
            &*FIELDS,
        )
        .map_err(|error| match error {
            ScanSetupError::Bind(_) => StatusCode::UNPROCESSABLE_ENTITY,
            ScanSetupError::Schema(error) | ScanSetupError::Source(error)
                if error.is_artifact_corruption() =>
            {
                StatusCode::INTERNAL_SERVER_ERROR
            }
            _ => StatusCode::SERVICE_UNAVAILABLE,
        })?;
        if !scan
            .schema
            .keys()
            .iter()
            .any(|key| key.as_str() == "dep.head")
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let mut sink = Exploration {
            focus: draft.focus,
            reader: inspector.reader_clone(),
            keys: scan.schema.keys().to_vec(),
            counts: Counts::default(),
            relations: BTreeMap::new(),
            example_bytes: 0,
        };
        let (outcome, omissions) = scan.execute(
            &scan_ready.pool,
            &cancel,
            PolicySelection::Apply.into(),
            &mut sink,
            &mut |_, _: &Exploration| {},
        );
        match outcome {
            Ok(RunOutcome::Completed(_)) if omissions.is_none() => Ok(sink.finish()),
            Err(ExecutionError::Sink(_) | ExecutionError::SinkLimit(_)) => {
                Err(StatusCode::UNPROCESSABLE_ENTITY)
            }
            _ => Err(StatusCode::SERVICE_UNAVAILABLE),
        }
    })
    .await;
    match result {
        Ok(Ok(counts)) => {
            if let Err(error) = store
                .coordinators
                .displayed_snapshot(&workbench, revision)
                .await
            {
                return super::inspection_response(error.into());
            }
            ([(header::CACHE_CONTROL, "no-store")], Json(counts)).into_response()
        }
        Ok(Err(StatusCode::INTERNAL_SERVER_ERROR)) => {
            super::corrupt_artifact_response(&runtime, &ready).await
        }
        Ok(Err(status)) => status.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
