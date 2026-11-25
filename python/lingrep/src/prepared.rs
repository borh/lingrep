use std::path::PathBuf;

use lingrep_core::corpus::SourceMetadataProjection;
use lingrep_core::execution::{
    BoundSentenceInput, ExecutionBatch, ExecutionLimits, ExecutionSentence, SentenceBatchSource,
};
use lingrep_core::token_match::{AttributeKey, AttributeKind, AttributeOrdinal, TokenSequence};
use lingrep_corpus::{CorpusArtifact, PreparedSentenceSource, SentenceExclusions};
use pyo3::exceptions::PyOSError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use crate::{invalid, query::ColumnValue};

#[pyclass]
pub(crate) struct PreparedTokenStream {
    source: Option<PreparedSentenceSource>,
    attributes: Vec<(AttributeKey, AttributeOrdinal, AttributeKind)>,
    flags: Vec<String>,
    flagged_exclusions: Option<SentenceExclusions>,
}

#[pymethods]
impl PreparedTokenStream {
    #[new]
    #[pyo3(signature = (path, attributes, flags, exclude_sentences=None, flag_exclusions=false))]
    fn new(
        py: Python<'_>,
        path: PathBuf,
        attributes: Vec<String>,
        flags: Vec<String>,
        exclude_sentences: Option<PathBuf>,
        flag_exclusions: bool,
    ) -> PyResult<Self> {
        py.detach(move || {
            let artifact =
                CorpusArtifact::open(&path).map_err(|e| PyOSError::new_err(e.to_string()))?;
            let exclusions = exclude_sentences
                .map(|path| {
                    SentenceExclusions::read(&path, &artifact).map_err(|error| {
                        invalid(format!("exclude_sentences {}: {error}", path.display()))
                    })
                })
                .transpose()?;
            let schema = artifact.token_schema().map_err(invalid)?;
            let keys = attributes
                .iter()
                .map(AttributeKey::new)
                .collect::<Result<Vec<_>, _>>()
                .map_err(invalid)?;
            for key in &keys {
                if schema.kind_for_key(key).is_none() {
                    return Err(invalid(format!("unknown token attribute {key}")));
                }
            }
            let projection = schema
                .bind_projection(keys.iter().cloned())
                .map_err(invalid)?;
            let columns = keys
                .into_iter()
                .map(|key| {
                    let ordinal = projection.ordinal_for_key(&key).expect("validated key");
                    let kind = projection.kind(ordinal).expect("bound attribute kind");
                    (key, ordinal, kind)
                })
                .collect();
            let source = if flags.is_empty() {
                artifact.bound_sentence_source(&projection)
            } else {
                let metadata = SourceMetadataProjection::new(
                    flags.iter().map(|key| format!("@sentence.{key}")).collect(),
                )
                .map_err(invalid)?;
                let reader = artifact.provenance_reader().map_err(invalid)?;
                artifact.bound_sentence_source_with_metadata(&projection, metadata, reader)
            }
            .map_err(invalid)?;
            let (source, flagged_exclusions) = match exclusions {
                Some(exclusions) if !flag_exclusions => {
                    (source.with_excluded_sentences(exclusions.ordinals), None)
                }
                exclusions => (source, exclusions),
            };
            Ok(Self {
                source: Some(source),
                attributes: columns,
                flags,
                flagged_exclusions,
            })
        })
    }

    #[getter]
    fn attribute_is_set(&self) -> Vec<bool> {
        self.attributes
            .iter()
            .map(|(_, _, kind)| *kind == AttributeKind::StringSet)
            .collect()
    }

    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Option<Py<PyDict>>> {
        let Some(source) = self.source.as_mut() else {
            return Ok(None);
        };
        let batch = py.detach(|| {
            source.next_batch(&ExecutionLimits {
                max_stage_sentences: 256,
                ..ExecutionLimits::default()
            })
        });
        let result = match batch {
            Ok(Some(ExecutionBatch::BoundTokenized { sentences, .. })) => {
                self.columns(py, &sentences).map(Some)
            }
            Ok(None) => Ok(None),
            Err(error) => Err(invalid(error)),
            Ok(Some(_)) => Err(invalid("expected bound prepared tokens")),
        };
        if !matches!(result, Ok(Some(_))) {
            self.source = None;
        }
        result
    }
}

impl PreparedTokenStream {
    fn columns(
        &self,
        py: Python<'_>,
        sentences: &[ExecutionSentence<BoundSentenceInput>],
    ) -> PyResult<Py<PyDict>> {
        let rows = sentences
            .iter()
            .map(|sentence| sentence.value.words().len())
            .sum();
        let mut documents = Vec::with_capacity(rows);
        let mut corpus_sentences = Vec::with_capacity(rows);
        let mut document_sentences = Vec::with_capacity(rows);
        let mut token_indices = Vec::with_capacity(rows);
        let mut char_starts = Vec::with_capacity(rows);
        let mut char_ends = Vec::with_capacity(rows);
        for sentence in sentences {
            let words = sentence.value.words();
            for index in 0..words.len() {
                documents.push(sentence.location.document_ordinal);
                corpus_sentences.push(sentence.location.corpus_sentence_ordinal);
                document_sentences.push(sentence.location.document_sentence_ordinal);
                token_indices.push(index as u64);
                let span = words.char_span(index);
                char_starts.push(span.map(|span| span.start));
                char_ends.push(span.map(|span| span.end));
            }
        }
        let output = PyDict::new(py);
        for (name, values) in [
            ("document_ordinal", documents),
            ("corpus_sentence_ordinal", corpus_sentences),
            ("document_sentence_ordinal", document_sentences),
            ("token_index", token_indices),
        ] {
            output.set_item(name, values)?;
        }
        output.set_item("char_start", char_starts)?;
        output.set_item("char_end", char_ends)?;
        for (key, ordinal, _) in &self.attributes {
            let values = sentences
                .iter()
                .flat_map(|sentence| {
                    let words = sentence.value.words();
                    (0..words.len()).map(|index| {
                        words
                            .token(index)
                            .and_then(|word| word.value(*ordinal))
                            .map(ColumnValue::from)
                    })
                })
                .collect::<Vec<_>>();
            output.set_item(key.as_str(), pythonize::pythonize(py, &values)?)?;
        }
        for key in &self.flags {
            let mut values = Vec::with_capacity(rows);
            for sentence in sentences {
                let flag = sentence
                    .location
                    .source_metadata
                    .as_ref()
                    .and_then(|metadata| metadata.get("sentence"))
                    .and_then(|sentence| sentence.get(key));
                let value = match flag.filter(|flag| !flag.is_null()) {
                    Some(flag) => Some(flag.as_bool().ok_or_else(|| {
                        invalid(format!(
                            "sentence {} metadata {key:?} is not a boolean",
                            sentence.location.corpus_sentence_ordinal,
                        ))
                    })?),
                    None => None,
                };
                values.extend(std::iter::repeat_n(value, sentence.value.words().len()));
            }
            output.set_item(format!("@sentence.{key}"), values)?;
        }
        if let Some(exclusions) = &self.flagged_exclusions {
            let mut values = Vec::with_capacity(rows);
            for sentence in sentences {
                let excluded = exclusions
                    .ordinals
                    .contains(sentence.location.corpus_sentence_ordinal);
                values.extend(std::iter::repeat_n(excluded, sentence.value.words().len()));
            }
            output.set_item("sentence_excluded", values)?;
        }
        Ok(output.unbind())
    }
}
