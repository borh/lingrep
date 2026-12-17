use std::io;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    OccurrenceOutput, ProjectionCatalog, Result, SentenceProjection, completed,
    project_occurrences_with_provenance,
};
use crate::coordinator::CoordinatorRegistry;
use crate::corpus_runtime::ReadyCorpus;
use crate::result_index::ResultIndex;
use crate::snapshot::CompletedSnapshot;
use crate::state::RequestStore;

const PAGE_ROWS: usize = 16;
const PAGES_PER_CHUNK: usize = 4;
const TARGET_CHUNK_BYTES: usize = 128 * 1024;

/// One record of a `lingrep.question-results/v2` export.
#[derive(Serialize)]
struct QuestionResults {
    schema: &'static str,
    #[serde(flatten)]
    event: QuestionResultsEvent,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum QuestionResultsEvent {
    Run(Value),
    Match(Value),
    Complete(Value),
}

impl QuestionResultsEvent {
    fn write(self, bytes: &mut Vec<u8>) -> io::Result<()> {
        let record = QuestionResults {
            schema: "lingrep.question-results/v2",
            event: self,
        };
        serde_json::to_writer(&mut *bytes, &record).map_err(io::Error::other)?;
        bytes.push(b'\n');
        Ok(())
    }
}

fn slim_exported_match(row: &mut Value) {
    for side in ["left_context", "right_context"] {
        for token in row[side].as_array_mut().into_iter().flatten() {
            let Some(token) = token.as_object_mut() else {
                continue;
            };
            token.remove("index");
            if let Some(attributes) = token.get_mut("attributes").and_then(Value::as_object_mut)
                && attributes.contains_key("surface")
                && attributes.get("surface") == attributes.get("text")
            {
                attributes.remove("text");
            }
        }
    }
}

enum Step {
    Run,
    After(i64),
    Done,
}

struct Export {
    snapshot: Arc<CompletedSnapshot>,
    ready: ReadyCorpus,
    index: Arc<ResultIndex>,
    coordinators: Arc<CoordinatorRegistry>,
    step: Step,
}

impl Export {
    async fn next(mut self) -> io::Result<Option<(Vec<u8>, Self)>> {
        let mut bytes = Vec::new();
        self.step = match self.step {
            Step::Run => {
                let mut data =
                    json!({"analysis_identity":self.identity(),"source":self.snapshot.source});
                if let Some(vectors) = &self.snapshot.vectors_binding {
                    data["vectors_blake3"] = json!(vectors.digest.to_hex().as_str());
                }
                QuestionResultsEvent::Run(data).write(&mut bytes)?;
                Step::After(-1)
            }
            Step::After(cursor) => self.matches(cursor, &mut bytes).await?,
            Step::Done => return Ok(None),
        };
        Ok(Some((bytes, self)))
    }

    fn identity(&self) -> String {
        lingrep_corpus::format_identity(self.ready.artifact.analysis_identity().as_bytes())
    }

    async fn matches(&self, mut cursor: i64, bytes: &mut Vec<u8>) -> io::Result<Step> {
        // Neither the read permit nor the decoded block should outlive this chunk.
        let _permit = self.coordinators.acquire_reading_permit().await;
        let mut decoder =
            SentenceProjection::new(&self.ready, self.index.publication_attributes(), usize::MAX)
                .map_err(|e| io::Error::other(e.message().to_owned()))?;
        for _ in 0..PAGES_PER_CHUNK {
            let page = self
                .index
                .export_page(cursor, PAGE_ROWS)
                .await
                .map_err(io::Error::other)?;
            let Some(last) = page.last() else {
                let total: u64 = self.snapshot.patterns.iter().map(|p| p.exact_total).sum();
                QuestionResultsEvent::Complete(json!({
                    "analysis_identity":self.identity(),
                    "counters":{"matches_found":total}
                }))
                .write(bytes)?;
                return Ok(Step::Done);
            };
            cursor = last.sequence as i64;
            let (rows, _) = project_occurrences_with_provenance(
                &mut decoder,
                &page,
                ProjectionCatalog::Completed(&self.snapshot),
                OccurrenceOutput::Matches,
            )
            .await
            .map_err(|e| io::Error::other(e.message().to_owned()))?;
            for mut row in rows {
                slim_exported_match(&mut row);
                QuestionResultsEvent::Match(row).write(bytes)?;
            }
            if bytes.len() >= TARGET_CHUNK_BYTES {
                break;
            }
        }
        Ok(Step::After(cursor))
    }
}

pub(super) async fn download(
    State(store): State<RequestStore>,
    Path(id): Path<String>,
) -> Result<Response> {
    let (snapshot, ready, index) = {
        let _permit = store.coordinators.acquire_reading_permit().await;
        completed(&store, &id).await?
    };
    let export = Export {
        snapshot,
        ready,
        index,
        coordinators: store.coordinators,
        step: Step::Run,
    };
    let stream = futures::stream::try_unfold(export, Export::next).inspect(move |item| {
        if let Err(error) = item {
            tracing::error!(run = %id, %error, "question result export stream failed");
        }
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=matches.jsonl",
            ),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_exported_match_keeps_only_what_its_span_and_surface_do_not_already_say() {
        let mut row = serde_json::json!({
            "span": {"start": 2, "end": 3},
            "tokens": [{"index": 2, "attributes": {"surface": "猫", "text": "猫"}}],
            "left_context": [
                {"index": 0, "attributes": {"surface": "ＡＢ", "text": "ab", "upos": "NOUN"}},
                {"index": 1, "space_before": true, "attributes": {"surface": "の", "text": "の"}},
            ],
            "right_context": [{"index": 3, "attributes": {"text": "。"}}],
        });
        super::slim_exported_match(&mut row);
        assert_eq!(
            row,
            serde_json::json!({
                "span": {"start": 2, "end": 3},
                "tokens": [{"index": 2, "attributes": {"surface": "猫", "text": "猫"}}],
                "left_context": [
                    {"attributes": {"surface": "ＡＢ", "text": "ab", "upos": "NOUN"}},
                    {"space_before": true, "attributes": {"surface": "の"}},
                ],
                "right_context": [{"attributes": {"text": "。"}}],
            })
        );
    }
}
