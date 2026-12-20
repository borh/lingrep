//! Projection of indexed occurrences and their documents into the JSON rows
//! that the question pages read.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lingrep_core::corpus::{DivisionId, MetadataScalar, MetadataValue};
use lingrep_core::execution::{
    ExecutionBatch, ExecutionLimits, SentenceBatchSource, TokenizedAdmission,
};
use lingrep_core::fsm::LexicalProjectedKeyValue;
use lingrep_core::token_match::{AttributeKey, BoundTokenSentence};
use lingrep_corpus::{PreparedSentenceSource, SentenceProvenance};
use serde::Serialize;
use serde_json::{Value, json};

use super::{Result, invalid, unavailable};
use crate::corpus_runtime::ReadyCorpus;
use crate::graph_binding_view::GraphBindingView;
use crate::question_corpus::token_rows_for_keys;
use crate::result_index::ResultOccurrence;
use crate::snapshot::{CaptureDescriptor, CompletedSnapshot};

pub(super) async fn provenance(
    ready: &ReadyCorpus,
    ordinals: &[u64],
) -> Result<Vec<Option<SentenceProvenance>>> {
    let view = ready.provenance().await.map_err(unavailable)?;
    ready
        .artifact
        .sentence_provenance_page(&view, ordinals)
        .await
        .map_err(unavailable)
}

pub(super) struct DocumentMetadata<'a> {
    source: &'a str,
    fields: Option<Value>,
}

impl<'a> DocumentMetadata<'a> {
    pub(super) fn new(origin: Option<&'a SentenceProvenance>) -> Self {
        Self {
            source: origin.map_or("", |p| &*p.location.source_name),
            fields: origin
                .and_then(|p| p.rich.metadata_json.as_deref())
                .and_then(|text| serde_json::from_str(text).ok()),
        }
    }

    pub(super) fn field(&self, key: &str) -> String {
        self.fields
            .as_ref()
            .and_then(|value| value.get(key))
            .map_or_default(|value| {
                value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned)
            })
    }

    pub(super) fn document(&self, ordinal: u64, matches: u64) -> super::Document {
        let mut title = self.field("title");
        if title.trim().is_empty() {
            title = self.field("newdoc_id");
        }
        super::Document {
            ordinal,
            matches,
            title: crate::document_label::document_title(title, self.source),
            author: self.field("author"),
        }
    }
}

pub(super) enum OccurrenceOutput {
    Matches,
    DocumentPage,
    WorkSamples,
    WorkResults,
}

#[derive(Serialize)]
struct WorkLocation {
    #[serde(skip_serializing_if = "Option::is_none")]
    chapter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    paragraph_start: Option<u64>,
    sentence: u64,
}

fn work_location(
    origin: Option<&SentenceProvenance>,
    paragraph_starts: &BTreeMap<DivisionId, u64>,
    sentence: u64,
    sentence_in_work: u64,
) -> WorkLocation {
    let structure = origin.map(|origin| &origin.rich.structure);
    let chapter = structure
        .and_then(|structure| {
            structure.divisions.iter().rev().find_map(|division| {
                if !matches!(division.kind.as_str(), "chapter" | "section") {
                    return None;
                }
                division.metadata.iter().find_map(|(key, value)| {
                    if key == "title"
                        && let MetadataValue::Scalar(MetadataScalar::String(title)) = value
                        && !title.trim().is_empty()
                    {
                        Some(title.trim())
                    } else {
                        None
                    }
                })
            })
        })
        .map(|title| {
            if let Some((end, _)) = title.char_indices().nth(160) {
                format!("{}…", title.get(..end).unwrap_or(title))
            } else {
                title.to_owned()
            }
        });
    let paragraph_start = structure
        .and_then(|structure| structure.innermost("paragraph"))
        .and_then(|id| paragraph_starts.get(&id).copied())
        .filter(|start| *start <= sentence)
        .and_then(|start| start.checked_sub(sentence.checked_sub(sentence_in_work)?))
        .map(|start| start + 1);
    WorkLocation {
        chapter,
        paragraph_start,
        sentence: sentence_in_work + 1,
    }
}

pub(super) fn sentence_ordinals(occurrences: &[ResultOccurrence]) -> Vec<u64> {
    let mut ordinals: Vec<_> = occurrences
        .iter()
        .map(|row| row.reference.sentence_index)
        .collect();
    ordinals.sort_unstable();
    ordinals.dedup();
    ordinals
}

/// A single question response can read many pattern pages. The source keeps
/// one partially decoded block and is bound to this corpus and column set.
pub(super) struct SentenceProjection {
    ready: ReadyCorpus,
    attributes: Arc<[AttributeKey]>,
    max_sentence_bytes: usize,
    source: Option<Box<PreparedSentenceSource>>,
}

impl SentenceProjection {
    pub(super) fn new(
        ready: &ReadyCorpus,
        keys: &[AttributeKey],
        max_sentence_bytes: usize,
    ) -> Result<Self> {
        let schema = ready.artifact.token_schema().map_err(unavailable)?;
        let attributes = keys
            .iter()
            .filter(|key| schema.kind_for_key(key).is_some())
            .cloned()
            .collect();
        Ok(Self {
            ready: ready.clone(),
            attributes,
            max_sentence_bytes,
            source: None,
        })
    }

    #[cfg(test)]
    pub(super) fn decoded_blocks(&self) -> usize {
        self.source
            .as_ref()
            .map_or(0, |source| source.decoded_block_count())
    }

    pub(super) fn decode<T>(
        &mut self,
        unique_sentences: Vec<u64>,
        project: impl Fn(BoundTokenSentence, &[AttributeKey]) -> T,
    ) -> std::result::Result<HashMap<u64, T>, String> {
        let artifact = &self.ready.artifact;
        let attributes = &self.attributes;
        let max_sentence_bytes = self.max_sentence_bytes;
        let mut decoded_map = HashMap::with_capacity(unique_sentences.len());
        if unique_sentences.is_empty() {
            return Ok(decoded_map);
        }
        if unique_sentences
            .last()
            .is_some_and(|&ordinal| ordinal >= artifact.sentence_count())
        {
            return Err("sentence ordinal is outside the corpus".into());
        }
        if unique_sentences.len() == 1 {
            let ordinal = unique_sentences[0];
            let reader = self
                .ready
                .reader()
                .map_err(|error| error.to_string())?
                .bind(&self.ready.identity)
                .ok_or("The corpus is unavailable.")?;
            let sentence = reader
                .sentence_projection_bounded(ordinal, attributes, max_sentence_bytes)
                .map_err(|error| error.to_string())?;
            if let Some(words) = sentence {
                decoded_map.insert(ordinal, project(words, attributes));
            }
            return Ok(decoded_map);
        }
        let mut source = if let Some(source) = self.source.take() {
            *source
        } else {
            let schema = artifact.token_schema().map_err(|error| error.to_string())?;
            let projection = schema
                .bind_projection(attributes.iter().cloned())
                .map_err(|error| error.to_string())?;
            artifact
                .bound_sentence_source(&projection)
                .map_err(|error| error.to_string())?
                .with_decode_pool(Arc::clone(&self.ready.pool))
        };
        let count = unique_sentences.len();
        source = source
            .with_ordinal_range(0..artifact.sentence_count())
            .with_ordinals(unique_sentences)
            .map_err(|error| error.to_string())?;
        let batch_limit = if max_sentence_bytes == usize::MAX {
            usize::MAX
        } else {
            source = source.with_tokenized_admission(TokenizedAdmission::Omit);
            max_sentence_bytes.max(64 * 1024 * 1024)
        };
        let limits = ExecutionLimits {
            max_stage_sentences: count,
            max_tokenized_bytes: batch_limit,
            ..ExecutionLimits::default()
        };
        while let Some(batch) = source
            .next_batch(&limits)
            .map_err(|error| error.to_string())?
        {
            if let ExecutionBatch::BoundTokenized { sentences, .. } = batch {
                for sentence in sentences {
                    let ordinal = sentence.location.corpus_sentence_ordinal;
                    let words = sentence.value.into_words();
                    if max_sentence_bytes == usize::MAX
                        || words.resident_bytes().map_err(|error| error.to_string())?
                            <= max_sentence_bytes
                    {
                        decoded_map.insert(ordinal, project(words, attributes));
                    }
                }
            }
        }
        self.source = Some(Box::new(source));
        Ok(decoded_map)
    }

    async fn decode_rows(
        &mut self,
        ordinals: Vec<u64>,
    ) -> Result<HashMap<u64, (BoundTokenSentence, Vec<crate::question_corpus::TokenRow>)>> {
        let mut worker = Self {
            ready: self.ready.clone(),
            attributes: Arc::clone(&self.attributes),
            max_sentence_bytes: self.max_sentence_bytes,
            source: self.source.take(),
        };
        let (source, decoded) = tokio::task::spawn_blocking(move || {
            let decoded = worker.decode(ordinals, |words, attributes| {
                let rows = token_rows_for_keys(&words, attributes);
                (words, rows)
            });
            (worker.source, decoded)
        })
        .await
        .map_err(unavailable)?;
        self.source = source;
        decoded.map_err(unavailable)
    }
}

fn omitted_preview(mut address: Value) -> Value {
    address["preview_omitted"] = json!(true);
    address["surface"] = json!("");
    address["tokens"] = json!([]);
    address
}

pub(super) enum ProjectionCatalog<'a> {
    Completed(&'a CompletedSnapshot),
    Live {
        patterns: &'a [String],
        captures: &'a [CaptureDescriptor],
    },
}

pub(super) async fn project_occurrences(
    ready: &ReadyCorpus,
    occurrences: &[ResultOccurrence],
    catalog: ProjectionCatalog<'_>,
    publication_attributes: &[lingrep_core::token_match::AttributeKey],
    max_sentence_bytes: usize,
    projection: OccurrenceOutput,
) -> Result<Vec<Value>> {
    let mut decoder = SentenceProjection::new(ready, publication_attributes, max_sentence_bytes)?;
    let (rows, _) =
        project_occurrences_with_provenance(&mut decoder, occurrences, catalog, projection).await?;
    Ok(rows)
}

pub(super) async fn project_occurrences_with_provenance(
    decoder: &mut SentenceProjection,
    occurrences: &[ResultOccurrence],
    catalog: ProjectionCatalog<'_>,
    projection: OccurrenceOutput,
) -> Result<(Vec<Value>, HashMap<u64, Option<SentenceProvenance>>)> {
    if occurrences.is_empty() {
        return Ok((Vec::new(), HashMap::new()));
    }
    let mut page_bytes_remaining: Option<usize> = match projection {
        OccurrenceOutput::Matches => None,
        OccurrenceOutput::DocumentPage
        | OccurrenceOutput::WorkSamples
        | OccurrenceOutput::WorkResults => Some(32 * 1024 * 1024),
    };
    let unique_sentences = sentence_ordinals(occurrences);
    let ready = decoder.ready.clone();
    let decode = decoder.decode_rows(unique_sentences.clone());
    let (decoded, origins) = tokio::join!(decode, provenance(&ready, &unique_sentences));
    let origins_by_sentence: HashMap<u64, Option<SentenceProvenance>> =
        unique_sentences.into_iter().zip(origins?).collect();
    let decoded_by_sentence = decoded?;
    let max_sentence_bytes = decoder.max_sentence_bytes;
    let include_work_location = matches!(
        projection,
        OccurrenceOutput::WorkSamples | OccurrenceOutput::WorkResults
    );
    let mut paragraph_starts = BTreeMap::new();
    if include_work_location {
        let paragraphs = origins_by_sentence
            .values()
            .flatten()
            .filter_map(|origin| origin.rich.structure.innermost("paragraph"))
            .collect::<std::collections::BTreeSet<_>>();
        if !paragraphs.is_empty() {
            paragraph_starts = ready
                .provenance()
                .await
                .map_err(unavailable)?
                .paragraph_starts(&paragraphs)
                .await
                .map_err(unavailable)?;
        }
    }

    let mut output = Vec::with_capacity(occurrences.len());
    for occurrence in occurrences {
        let sentence = occurrence.reference.sentence_index;
        let origin = origins_by_sentence.get(&sentence).and_then(Option::as_ref);
        let range = occurrence.reference.span.clone();
        let key = occurrence.reference.pattern_key.index();
        let (pattern, captures) = match &catalog {
            ProjectionCatalog::Completed(snapshot) => (
                snapshot.patterns.get(key).map(|pattern| &pattern.name),
                snapshot.capture_catalog.as_ref(),
            ),
            ProjectionCatalog::Live { patterns, captures } => (patterns.get(key), *captures),
        };
        let pattern = pattern.ok_or_else(|| invalid("This pattern is not part of this run."))?;
        let source_name = if occurrence.source_name.is_empty() {
            origin.map_or("", |origin| &*origin.location.source_name)
        } else {
            occurrence.source_name.as_ref()
        };
        let address = || {
            let mut row = json!({
                "sequence": occurrence.sequence,
                "pattern": pattern,
                "definition": occurrence.definition.as_deref().unwrap_or(pattern),
                "span": {"start": range.start, "end": range.end},
                "corpus_sentence_ordinal": sentence,
                "source_name": source_name,
                "document_ordinal": occurrence.document_ordinal,
                "document_sentence_ordinal": occurrence.document_sentence_ordinal
            });
            if include_work_location {
                row["work_location"] = json!(work_location(
                    origin,
                    &paragraph_starts,
                    sentence,
                    occurrence.document_sentence_ordinal,
                ));
            }
            row
        };
        let Some((decoded, tokens)) = decoded_by_sentence.get(&sentence) else {
            if max_sentence_bytes == usize::MAX {
                return Err(unavailable(
                    "an indexed sentence could not be loaded for export",
                ));
            }
            output.push(omitted_preview(address()));
            continue;
        };
        if range.end > tokens.len() || range.start >= range.end {
            return Err(invalid(
                "The saved match span could not be read. Run this question again.",
            ));
        }
        let projected_captures = occurrence.reference.captures.iter().enumerate().map(|(index,capture)|{
            let descriptor=captures.get(capture.capture_key.index()).ok_or_else(||invalid("The saved capture could not be read. Run this question again."))?;
            if capture.span.end>tokens.len() || capture.span.start>capture.span.end{return Err(invalid("The saved capture span could not be read. Run this question again."));}
            let mut value=json!({"name":descriptor.name,"hygienic_path":descriptor.path,"span":{"start":capture.span.start,"end":capture.span.end}});
            if let Some(Some(span))=occurrence.capture_char_spans.get(index){value["char_span"]=json!({"start":span.start,"end":span.end});}
            Ok(value)
        }).collect::<Result<Vec<_>>>()?;
        let mut row = address();
        row["captures"] = json!(projected_captures);
        row["surface"] = json!(lingrep_core::token_match::display_text(
            decoded,
            range.clone()
        ));
        row["tokens"] = json!(&tokens[range.clone()]);
        row["left_context"] = json!(&tokens[range.start.saturating_sub(24)..range.start]);
        row["right_context"] =
            json!(&tokens[range.end..range.end.saturating_add(24).min(tokens.len())]);
        if matches!(projection, OccurrenceOutput::WorkSamples) {
            use lingrep_core::token_match::display_text;
            let mut before = display_text(decoded, 0..range.start);
            if range.start > 0 && tokens[range.start].space_before {
                before.push(' ');
            }
            let mut after = String::new();
            if tokens
                .get(range.end)
                .is_some_and(|token| token.space_before)
            {
                after.push(' ');
            }
            after.push_str(&display_text(decoded, range.end..tokens.len()));
            row["sentence_text"] = json!([before, row["surface"], after]);
        }
        if let Some(span) = &occurrence.char_span {
            row["char_span"] = json!({"start":span.start,"end":span.end});
        }
        if !occurrence.reference.interpretations.is_empty() {
            row["interpretations"] = json!(occurrence.reference.interpretations);
        }
        if !occurrence.reference.graph_bindings.is_empty() {
            row["graph_bindings"] = json!(
                occurrence
                    .reference
                    .graph_bindings
                    .iter()
                    .map(GraphBindingView)
                    .collect::<Vec<_>>()
            );
        }
        if let Some(lexical) = &occurrence.reference.lexical {
            row["lexical"] = json!({"term":lexical.term,"matched_by":lexical.matched_by});
        }
        if let Some(unit) = &occurrence.unit {
            row["unit"] = json!(unit);
        }
        let key = occurrence
            .key
            .as_ref()
            .map(|fields| {
                fields
                    .iter()
                    .map(|f| json!({"kind":"scalar","name":f.name,"value":f.value}))
                    .collect::<Vec<_>>()
            })
            .or_else(|| {
                occurrence.lexical_key.as_ref().map(|fields| {
                    fields
                        .iter()
                        .map(|f| match &f.value {
                            LexicalProjectedKeyValue::Scalar(value) => {
                                json!({"kind":"scalar","name":f.name,"value":value})
                            }
                            LexicalProjectedKeyValue::Segments(values) => {
                                json!({"kind":"list","name":f.name,"values":values})
                            }
                        })
                        .collect::<Vec<_>>()
                })
            });
        if let Some(key) = key {
            row["key"] = json!(key);
        }
        if !occurrence.tags.is_empty() {
            row["tags"] = json!(
                occurrence
                    .tags
                    .iter()
                    .map(|(name, value)| json!({"name":name,"value":value}))
                    .collect::<Vec<_>>()
            );
        }
        let document =
            projected_document_metadata(origin.and_then(|p| p.rich.metadata_json.as_deref()));
        if !document.is_empty() {
            row["source_metadata"] = json!({"document":document});
        }
        if let Some(metadata) = &occurrence.source_metadata {
            row["source_metadata"] = json!(metadata);
        }
        if let Some(remaining) = &mut page_bytes_remaining {
            let bytes = serde_json::to_vec(&row).map_err(unavailable)?.len();
            if bytes <= *remaining {
                *remaining -= bytes;
            } else {
                row = omitted_preview(address());
            }
        }
        output.push(row);
    }
    Ok((output, origins_by_sentence))
}

fn projected_document_metadata(metadata_json: Option<&str>) -> serde_json::Map<String, Value> {
    let mut document = serde_json::Map::new();
    if let Some(metadata) = metadata_json.and_then(|text| serde_json::from_str::<Value>(text).ok())
    {
        for key in [
            "title",
            "newdoc_id",
            "author",
            "identifier",
            "release",
            "url",
            "doi",
        ] {
            if let Some(value) = metadata.get(key) {
                document.insert(key.into(), value.clone());
            }
        }
    }
    document
}

#[cfg(test)]
mod tests {
    #[test]
    fn projected_document_metadata_keeps_only_title_author_and_source_link_keys() {
        let raw = r#"{"title":"坊っちゃん","author":"夏目 漱石","identifier":"000752_000148","release":"c373bb085971c6a88d8aa1c164788c53ebf304ab501a6f5188c3077ac5482916","url":"https://soranoha.org/works/000752_000148/","doi":"10.5281/zenodo.23469644","body_character_count":50000}"#;
        let doc = super::projected_document_metadata(Some(raw));
        assert_eq!(
            serde_json::Value::Object(doc),
            serde_json::json!({
                "title": "坊っちゃん",
                "author": "夏目 漱石",
                "identifier": "000752_000148",
                "release": "c373bb085971c6a88d8aa1c164788c53ebf304ab501a6f5188c3077ac5482916",
                "url": "https://soranoha.org/works/000752_000148/",
                "doi": "10.5281/zenodo.23469644",
            })
        );
    }
    #[test]
    fn work_location_uses_authored_structure_and_falls_back_to_a_work_sentence() {
        use std::collections::BTreeMap;
        use std::sync::Arc;

        use lingrep_core::corpus::{
            Division, DivisionId, DocumentId, MetadataScalar, MetadataValue, StructuralContext,
        };
        use lingrep_corpus::{
            ActiveRegion, RichSentenceMetadata, SentenceLocation, SentenceProvenance,
        };
        use serde_json::json;

        let division = |id, kind, title: &str| {
            Arc::new(Division {
                source_id: None,
                id: DivisionId(id),
                document_id: DocumentId::new(4),
                kind,
                parent_id: None,
                metadata: Box::new([(
                    "title".into(),
                    MetadataValue::Scalar(MetadataScalar::String(title.into())),
                )]),
            })
        };
        let mut origin = SentenceProvenance {
            location: SentenceLocation {
                corpus_sentence_ordinal: 77,
                document_id: DocumentId::new(4),
                document_ordinal: 4,
                document_sentence_ordinal: 7,
                source_name: Arc::from("work.md"),
                source_metadata: None,
                lookaround_divisions: None,
            },
            rich: RichSentenceMetadata {
                structure: Arc::new(StructuralContext {
                    observations: Default::default(),
                    divisions: Box::new([
                        division(90, "chapter".into(), "Chapter 2"),
                        division(91, "section".into(), "The letter"),
                        division(92, "paragraph".into(), ""),
                    ]),
                }),
                region_labels: Box::new(["dialogue".into()]),
                metadata_json: None,
                sentence_metadata_json: None,
            },
            active_regions: Box::new([ActiveRegion {
                label: "dialogue".into(),
                first_sentence: 75,
                end_sentence: 80,
            }]),
        };
        let paragraphs = BTreeMap::from([(DivisionId(92), 75)]);
        assert_eq!(
            json!(super::work_location(Some(&origin), &paragraphs, 77, 7)),
            json!({"chapter":"The letter","paragraph_start":6,"sentence":8})
        );
        origin.rich.structure = Arc::default();
        assert_eq!(
            json!(super::work_location(Some(&origin), &paragraphs, 77, 7)),
            json!({"sentence":8})
        );
    }
}
