use lingrep_cli_common::protocol::query::borrowed::{Captures, GraphBindings, LexicalMatch};
use lingrep_core::analysis::{
    AnalyzedInput, AnalyzerFamily, ExtractionProfile, declared_token_schema,
};
use lingrep_core::execution::{BoundSentenceInput, EnhancedGraphInput};
use lingrep_core::fsm::{
    BoundCatalog, BoundSentenceMatcher, CompileLimits, CompiledCatalog, Interpretation, Match,
    PatternSource, compile_catalog, normalize_inline_pattern, render_diagnostics,
    render_pattern_error,
};
use lingrep_core::token_match::{
    AttributeKey, AttributeKind, AttributeOrdinal, AttributeValueRef, BoundProjection,
    BoundTokenSentence, CharSpan, ProjectedAttributeValue, SchemaAttribute, TokenSchema,
    TokenSequence,
};
use pyo3::exceptions::{PyAttributeError, PyIndexError, PyKeyError};
use pyo3::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

use super::invalid;

fn key_list(keys: &[AttributeKey]) -> String {
    keys.iter()
        .map(AttributeKey::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The attributes an analyzer can supply for each token.
#[pyclass(frozen, eq, module = "lingrep")]
#[derive(Clone)]
pub struct Schema(pub Arc<TokenSchema>);

impl PartialEq for Schema {
    fn eq(&self, other: &Self) -> bool {
        self.0.digest() == other.0.digest()
    }
}

#[pymethods]
impl Schema {
    #[getter]
    fn attributes(&self) -> Vec<&str> {
        self.0.keys().iter().map(AttributeKey::as_str).collect()
    }

    fn __repr__(&self) -> String {
        format!("Schema({})", key_list(self.0.keys()))
    }

    /// Pairs each key with a string-set flag in the adapter's token-value order.
    #[staticmethod]
    #[pyo3(name = "_from_fields")]
    fn from_fields(fields: Vec<(String, bool)>) -> PyResult<Self> {
        let schema = TokenSchema::new(
            fields
                .iter()
                .map(|(key, set)| {
                    SchemaAttribute::new(
                        key,
                        if *set {
                            AttributeKind::StringSet
                        } else {
                            AttributeKind::Scalar
                        },
                    )
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(invalid)?,
        )
        .map_err(invalid)?;
        if fields.is_empty()
            || !schema
                .keys()
                .iter()
                .map(AttributeKey::as_str)
                .eq(fields.iter().map(|field| field.0.as_str()))
        {
            return Err(invalid("expected attributes in canonical projection order"));
        }
        Ok(Self(Arc::new(schema)))
    }
}

#[pyclass(frozen, module = "lingrep")]
pub struct Sentence {
    byte_offsets: OnceLock<Vec<usize>>,
    text: String,
    words: BoundTokenSentence,
    schema: Arc<TokenSchema>,
    projection: Arc<BoundProjection>,
}

impl Sentence {
    pub fn native(
        item: AnalyzedInput,
        schema: Arc<TokenSchema>,
        projection: Arc<BoundProjection>,
    ) -> Self {
        let (text, sentences) = item.into_parts();
        Self {
            byte_offsets: OnceLock::new(),
            text: text.text().to_owned(),
            words: sentences.into_vec().remove(0).into_words(),
            schema,
            projection,
        }
    }

    fn unknown(&self, key: &str) -> PyErr {
        PyKeyError::new_err(format!(
            "sentence carries no attribute {key}; it has {}",
            key_list(self.projection.keys())
        ))
    }

    /// Source text covered by token `index` when the sentence does not project `surface`.
    fn source_surface(&self, index: usize) -> Option<&str> {
        let span = self.words.char_span(index)?;
        let offsets = self.byte_offsets.get_or_init(|| {
            self.text
                .char_indices()
                .map(|(i, _)| i)
                .chain([self.text.len()])
                .collect()
        });
        self.text
            .get(*offsets.get(span.start as usize)?..*offsets.get(span.end as usize)?)
    }

    fn ordinal(&self, key: &str) -> PyResult<Option<AttributeOrdinal>> {
        match self.projection.ordinal_key(key) {
            None if key != "surface" => Err(self.unknown(key)),
            value => Ok(value),
        }
    }

    fn cell(&self, index: usize, key: &str) -> PyResult<Option<ColumnValue<'_>>> {
        Ok(self.value(index, self.ordinal(key)?))
    }

    fn value(&self, index: usize, ordinal: Option<AttributeOrdinal>) -> Option<ColumnValue<'_>> {
        let Some(ordinal) = ordinal else {
            return self.source_surface(index).map(ColumnValue::Scalar);
        };
        self.words
            .token(index)
            .and_then(|word| word.value(ordinal))
            .map(ColumnValue::from)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Cell {
    Scalar(String),
    Set(Vec<String>),
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum ColumnValue<'a> {
    Scalar(&'a str),
    Set(Vec<&'a str>),
}

impl<'a> From<AttributeValueRef<'a>> for ColumnValue<'a> {
    fn from(value: AttributeValueRef<'a>) -> Self {
        match value {
            AttributeValueRef::Scalar(value) => Self::Scalar(value),
            AttributeValueRef::StringSet(values) => {
                Self::Set(values.iter().map(AsRef::as_ref).collect())
            }
        }
    }
}

#[pymethods]
impl Sentence {
    #[getter]
    fn text(&self) -> &str {
        &self.text
    }

    #[getter]
    fn schema(&self) -> Schema {
        Schema(self.schema.clone())
    }

    /// Attributes carried by this sentence, a subset of its schema.
    #[getter]
    fn attributes(&self) -> Vec<&str> {
        self.projection
            .keys()
            .iter()
            .map(AttributeKey::as_str)
            .collect()
    }

    fn __len__(&self) -> usize {
        self.words.len()
    }

    fn __getitem__(slf: Bound<'_, Self>, index: isize) -> PyResult<Token> {
        let len = slf.get().words.len();
        let resolved = if index < 0 {
            index + len as isize
        } else {
            index
        };
        if resolved < 0 || resolved as usize >= len {
            return Err(PyIndexError::new_err("token index out of range"));
        }
        Ok(Token {
            sentence: slf.unbind(),
            index: resolved as usize,
        })
    }

    fn __iter__(slf: Py<Self>) -> TokenIter {
        TokenIter {
            sentence: slf,
            index: 0,
        }
    }

    fn __repr__(&self) -> String {
        format!("Sentence({:?}, {} tokens)", self.text, self.words.len())
    }

    #[getter]
    fn char_spans<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let spans = (0..self.words.len())
            .map(|index| self.words.char_span(index).map(RawSpan::from))
            .collect::<Vec<_>>();
        Ok(pythonize::pythonize(py, &spans)?)
    }

    #[pyo3(name = "_char_offsets")]
    fn char_offsets(&self) -> (Vec<Option<u32>>, Vec<Option<u32>>) {
        (0..self.words.len())
            .map(|index| {
                self.words
                    .char_span(index)
                    .map_or((None, None), |span| (Some(span.start), Some(span.end)))
            })
            .unzip()
    }

    #[pyo3(name = "_is_set")]
    fn is_set(&self, key: &str) -> PyResult<bool> {
        Ok(self
            .ordinal(key)?
            .and_then(|ordinal| self.projection.kind(ordinal))
            == Some(AttributeKind::StringSet))
    }

    fn column<'py>(&self, py: Python<'py>, key: &str) -> PyResult<Bound<'py, PyAny>> {
        let ordinal = self.ordinal(key)?;
        let column = (0..self.words.len())
            .map(|index| self.value(index, ordinal))
            .collect::<Vec<_>>();
        Ok(pythonize::pythonize(py, &column)?)
    }

    #[staticmethod]
    #[pyo3(name = "_from_projection")]
    fn from_projection(
        text: String,
        schema: &Schema,
        values: &Bound<'_, PyAny>,
        ranges: Vec<(usize, usize)>,
        word_ranges: Vec<(usize, usize)>,
        word_count: usize,
    ) -> PyResult<Self> {
        let schema = schema.0.clone();
        let projection = schema
            .bind_projection(schema.keys().iter().cloned())
            .map_err(invalid)?;
        let cells: Vec<Option<Cell>> = pythonize::depythonize(values)?;
        let cells = cells
            .into_iter()
            .map(|cell| match cell {
                Some(Cell::Scalar(value)) => ProjectedAttributeValue::scalar(value),
                Some(Cell::Set(values)) => ProjectedAttributeValue::string_set(values),
                None => ProjectedAttributeValue::missing_scalar(),
            })
            .collect();
        let words =
            BoundTokenSentence::from_projected_attribute_values(&projection, word_count, cells)
                .map_err(invalid)?;
        if ranges.len() != word_ranges.len() {
            return Err(invalid("incomplete surface alignment"));
        }
        let offsets = CharSpan::from_surface_ranges(
            &text,
            word_count,
            ranges
                .into_iter()
                .zip(word_ranges)
                .map(|((a, b), (i, j))| (a..b, i..j)),
        )
        .ok_or_else(|| invalid("invalid adapter token alignment"))?;
        Ok(Self {
            byte_offsets: OnceLock::new(),
            text,
            words: words.with_char_offsets(Some(Arc::new(offsets))),
            schema,
            projection: Arc::new(projection),
        })
    }
}

#[pyclass(module = "lingrep")]
struct TokenIter {
    sentence: Py<Sentence>,
    index: usize,
}

#[pymethods]
impl TokenIter {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> Option<Token> {
        if self.index == self.sentence.get().words.len() {
            return None;
        }
        let index = self.index;
        self.index += 1;
        Some(Token {
            sentence: self.sentence.clone_ref(py),
            index,
        })
    }
}

/// One token of a `Sentence`; attribute values are read from the sentence.
#[pyclass(frozen, module = "lingrep")]
pub struct Token {
    sentence: Py<Sentence>,
    index: usize,
}

#[pymethods]
impl Token {
    #[getter]
    fn index(&self) -> usize {
        self.index
    }

    #[getter]
    fn char_span<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let span = self
            .sentence
            .get()
            .words
            .char_span(self.index)
            .map(RawSpan::from);
        Ok(pythonize::pythonize(py, &span)?)
    }

    fn __getitem__<'py>(&self, py: Python<'py>, key: &str) -> PyResult<Bound<'py, PyAny>> {
        Ok(pythonize::pythonize(
            py,
            &self.sentence.get().cell(self.index, key)?,
        )?)
    }

    fn __getattr__<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyAny>> {
        let cell = self
            .sentence
            .get()
            .cell(self.index, name)
            .map_err(|_| PyAttributeError::new_err(name.to_owned()))?;
        Ok(pythonize::pythonize(py, &cell)?)
    }

    fn __repr__(&self) -> PyResult<String> {
        let sentence = self.sentence.get();
        Ok(match sentence.cell(self.index, "surface")? {
            Some(ColumnValue::Scalar(surface)) => format!("Token({surface:?})"),
            _ => format!("Token(index={})", self.index),
        })
    }
}

#[pyclass(frozen, module = "lingrep")]
pub struct CompiledQuery {
    catalog: CompiledCatalog,
    schema: Arc<TokenSchema>,
    /// Catalog bound only to the attributes that the query reads.
    minimal: Arc<BoundCatalog>,
    /// Cached binding for the most recent non-minimal projection passed to `find_matches`.
    recent: Mutex<Option<Arc<BoundCatalog>>>,
    #[pyo3(get)]
    diagnostics: Vec<String>,
}

impl CompiledQuery {
    /// Returns the catalog bound to the exact attributes in `projection`, or errors if any queried attribute is missing.
    fn bound_for(&self, projection: &BoundProjection) -> PyResult<Arc<BoundCatalog>> {
        if projection.schema_digest() != self.schema.digest() {
            return Err(invalid("query was compiled for a different token schema"));
        }
        if self.minimal.projection().keys() == projection.keys() {
            return Ok(self.minimal.clone());
        }
        let mut recent = self.recent.lock().expect("no panic while binding");
        if let Some(bound) = recent.as_ref()
            && bound.projection().keys() == projection.keys()
        {
            return Ok(bound.clone());
        }
        let bound = self
            .catalog
            .bind_with_projection(&self.schema, projection.keys().iter().cloned())
            .map_err(invalid)?;
        if bound.projection().keys() != projection.keys() {
            let missing = bound
                .projection()
                .keys()
                .iter()
                .filter(|key| !projection.keys().contains(key))
                .cloned()
                .collect::<Vec<_>>();
            return Err(invalid(format!(
                "sentence lacks attributes that the query reads: {}",
                key_list(&missing)
            )));
        }
        let bound = Arc::new(bound);
        *recent = Some(bound.clone());
        Ok(bound)
    }
}

#[derive(Serialize)]
struct RawSpan<T> {
    start: T,
    end: T,
}

#[derive(Serialize)]
struct RawMatch<'a> {
    pattern: &'a str,
    span: RawSpan<usize>,
    char_span: Option<RawSpan<u32>>,
    captures: Captures<'a>,
    interpretations: &'a [Interpretation],
    graph_bindings: GraphBindings<'a>,
    lexical: Option<LexicalMatch<'a>>,
}

impl From<CharSpan> for RawSpan<u32> {
    fn from(CharSpan { start, end }: CharSpan) -> Self {
        Self { start, end }
    }
}

#[pymethods]
impl CompiledQuery {
    #[staticmethod]
    #[pyo3(name = "_compile", signature = (source, name, inline, schema=None))]
    fn compile(
        py: Python<'_>,
        source: String,
        name: String,
        inline: bool,
        schema: Option<&Schema>,
    ) -> PyResult<Self> {
        let schema = match schema {
            Some(schema) => schema.0.clone(),
            None => Arc::new(
                declared_token_schema(AnalyzerFamily::Vibrato, ExtractionProfile::Morphology)
                    .expect("Vibrato morphology declares a token schema"),
            ),
        };
        py.detach(|| {
            let text = if inline {
                normalize_inline_pattern(&source)
            } else {
                source
            };
            let output =
                compile_catalog(PatternSource::named(&name, &text), CompileLimits::default())
                    .map_err(|error| invalid(render_pattern_error(Some(&text), &error)))?;
            if !output.matcher.lookaround_reach().is_empty() {
                return Err(invalid(
                    "cross-sentence lookarounds require a corpus search",
                ));
            }
            let minimal = output.matcher.bind(&schema).map_err(invalid)?;
            if minimal.requires_enhanced_graph() {
                return Err(invalid(
                    "enhanced dependency graphs are unavailable in sentence schema",
                ));
            }
            let mut diagnostics = output
                .diagnostics
                .iter()
                .map(|d| render_diagnostics(Some(&text), std::slice::from_ref(d)))
                .collect::<Vec<_>>();
            diagnostics.extend(
                minimal.unavailable_attributes().iter().map(|key| {
                    format!("attribute_unavailable: {} in sentence schema", key.as_str())
                }),
            );
            Ok(Self {
                catalog: output.matcher,
                schema,
                minimal: Arc::new(minimal),
                recent: Mutex::new(None),
                diagnostics,
            })
        })
    }

    #[getter]
    fn schema(&self) -> Schema {
        Schema(self.schema.clone())
    }

    /// Schema attributes that the query reads.
    #[getter]
    fn attributes(&self) -> Vec<&str> {
        self.minimal
            .projection()
            .keys()
            .iter()
            .map(AttributeKey::as_str)
            .collect()
    }

    fn __repr__(&self) -> String {
        format!(
            "CompiledQuery(reads {})",
            key_list(self.minimal.projection().keys())
        )
    }

    fn find_matches<'py>(
        &self,
        py: Python<'py>,
        sentence: &Sentence,
    ) -> PyResult<Bound<'py, PyAny>> {
        let bound = self.bound_for(&sentence.projection)?;
        let words = &sentence.words;
        let matches = py.detach(|| bound.find_matches(words)).map_err(invalid)?;
        Ok(pythonize::pythonize(py, &records(&matches, words))?)
    }

    #[pyo3(name = "_batch")]
    fn batch<'py>(
        &self,
        py: Python<'py>,
        engine: &super::Engine,
        texts: Vec<String>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (inputs, matches) = py.detach(|| {
            let batch = engine.analyze(texts, self.minimal.projection())?;
            let inputs = batch
                .into_inputs()
                .into_vec()
                .into_iter()
                .map(|input| {
                    let (_, sentences) = input.into_parts();
                    BoundSentenceInput::new(
                        sentences.into_vec().remove(0).into_words(),
                        EnhancedGraphInput::NotRequested,
                    )
                })
                .collect::<Vec<_>>();
            let matches = BoundSentenceMatcher::new(&self.minimal)
                .match_all(&engine.pool, &inputs)
                .map_err(invalid)?;
            Ok::<_, PyErr>((inputs, matches))
        })?;
        let rows = inputs
            .iter()
            .zip(&matches)
            .map(|(input, hits)| records(hits, input.words()))
            .collect::<Vec<_>>();
        Ok(pythonize::pythonize(py, &rows)?)
    }
}

fn records<'a>(matches: &'a [Match], words: &'a BoundTokenSentence) -> Vec<RawMatch<'a>> {
    matches
        .iter()
        .map(|m| RawMatch {
            pattern: &m.pattern,
            span: RawSpan {
                start: m.start,
                end: m.end,
            },
            char_span: words.char_span_for(m.start..m.end).map(Into::into),
            captures: Captures {
                captures: &m.captures,
                sentence: words,
                omit_absent_char_span: false,
            },
            interpretations: &m.interpretations,
            graph_bindings: GraphBindings {
                bindings: &m.graph_bindings,
                published: None,
            },
            lexical: m.lexical.as_deref().map(Into::into),
        })
        .collect()
}
