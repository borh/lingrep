use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::Path;
use std::sync::Arc;

use compact_str::CompactString;
use lingrep_core::analysis::AnalyzerDescriptor;
use lingrep_core::token_match::{
    AttributeKey, AttributeKind, AttributeValueRef, BoundProjection, BoundTokenSentence,
    ProjectedAttributeValue, SchemaAttribute, TokenSchema, TokenSequence,
};

use crate::error::CliError;

const MAX_ROW_BYTES: u64 = 65_536;

struct Label {
    document: u64,
    start: u64,
    end: u64,
    value: CompactString,
}

#[derive(Default)]
pub(crate) struct AlignmentCounts {
    pub(crate) matched: u64,
    pub(crate) partial: u64,
    pub(crate) unmatched: u64,
}

pub(crate) struct StandoffLabels {
    key: AttributeKey,
    reader: BufReader<File>,
    digest: blake3::Hash,
    observed: blake3::Hasher,
    line: Vec<u8>,
    line_number: u64,
    previous: Option<(u64, u64)>,
    next: Option<Label>,
    document: Option<u64>,
    document_offset: u64,
    counts: AlignmentCounts,
}

impl StandoffLabels {
    pub(crate) fn open(spec: &str) -> Result<Self, CliError> {
        let (key, path) = spec
            .split_once('=')
            .filter(|(key, path)| key.contains('.') && !path.is_empty())
            .ok_or_else(|| {
                CliError::InvalidArgs("--token-labels expects namespace.attribute=FILE".into())
            })?;
        let key =
            AttributeKey::new(key).map_err(|error| CliError::InvalidArgs(error.to_string()))?;
        let path = Path::new(path);
        let mut file = File::open(path).map_err(|error| CliError::from(error).at_path(path))?;
        if !file.metadata()?.is_file() {
            return Err(CliError::InvalidArgs(
                "--token-labels requires a regular file".into(),
            ));
        }
        let digest = blake3::Hasher::new().update_reader(&mut file)?.finalize();
        file.rewind()?;
        let mut source = Self {
            key,
            reader: BufReader::new(file),
            digest,
            observed: blake3::Hasher::new(),
            line: Vec::new(),
            line_number: 0,
            previous: None,
            next: None,
            document: None,
            document_offset: 0,
            counts: AlignmentCounts::default(),
        };
        source.advance()?;
        Ok(source)
    }

    pub(crate) fn schema(&self, base: &TokenSchema) -> Result<TokenSchema, CliError> {
        if base.kind_for_key(&self.key).is_some() {
            return Err(CliError::InvalidArgs(format!(
                "token label attribute {} is already supplied by the analyzer",
                self.key,
            )));
        }
        TokenSchema::new(
            base.attributes()
                .iter()
                .cloned()
                .chain([
                    SchemaAttribute::new(self.key.as_str(), AttributeKind::StringSet)
                        .map_err(CliError::corpus)?,
                ]),
        )
        .map_err(CliError::corpus)
    }

    pub(crate) fn descriptor(
        &self,
        base: &AnalyzerDescriptor,
        schema: &TokenSchema,
    ) -> AnalyzerDescriptor {
        let mut projection = blake3::Hasher::new();
        projection.update(b"lingrep.standoff-token-labels/v1\0");
        projection.update(base.projection_policy_digest());
        projection.update(self.digest.as_bytes());
        AnalyzerDescriptor::new(
            base.family(),
            base.profile(),
            base.segmentation(),
            base.normalization(),
            base.language_policy(),
            base.boundary_policy(),
            *base.implementation_digest(),
            *base.resource_manifest_digest(),
            *projection.finalize().as_bytes(),
            *base.alignment_policy_digest(),
            *base.component_closure_digest(),
            *base.output_config_digest(),
            schema.digest(),
        )
        .expect("the base descriptor has valid language and boundary policies")
    }

    fn advance(&mut self) -> Result<(), CliError> {
        self.next = None;
        loop {
            self.line.clear();
            let read = (&mut self.reader)
                .take(MAX_ROW_BYTES + 1)
                .read_until(b'\n', &mut self.line)?;
            if read == 0 {
                return Ok(());
            }
            self.line_number += 1;
            let invalid = |message| {
                CliError::InvalidArgs(format!(
                    "--token-labels line {}: {message}",
                    self.line_number
                ))
            };
            if read as u64 > MAX_ROW_BYTES {
                return Err(invalid("row exceeds 64 KiB"));
            }
            self.observed.update(&self.line);
            let row = std::str::from_utf8(&self.line)
                .map_err(|_| invalid("expected UTF-8"))?
                .trim_end_matches(['\n', '\r']);
            if row.is_empty() {
                continue;
            }
            let mut fields = row.split('\t');
            let mut integer = || {
                fields
                    .next()
                    .and_then(|field| field.parse().ok())
                    .ok_or_else(|| invalid("expected document ordinal, start, end and label"))
            };
            let (document, start, end) = (integer()?, integer()?, integer()?);
            let value = fields
                .next()
                .filter(|value| !value.is_empty())
                .ok_or_else(|| invalid("label is empty or missing"))?;
            if fields.next().is_some() || end <= start {
                return Err(invalid(
                    "expected four columns and a nonempty half-open span",
                ));
            }
            if self
                .previous
                .is_some_and(|previous| previous > (document, start))
            {
                return Err(invalid(
                    "rows must be sorted by document ordinal and start offset",
                ));
            }
            self.previous = Some((document, start));
            self.next = Some(Label {
                document,
                start,
                end,
                value: CompactString::new(value),
            });
            return Ok(());
        }
    }

    pub(crate) fn project(
        &mut self,
        document: u64,
        text: &str,
        words: &BoundTokenSentence,
        projection: &BoundProjection,
        max_tokenized_bytes: usize,
    ) -> Result<BoundTokenSentence, CliError> {
        if self.document != Some(document) {
            self.document = Some(document);
            self.document_offset = 0;
        }
        while self
            .next
            .as_ref()
            .is_some_and(|label| label.document < document)
        {
            self.counts.unmatched += 1;
            self.advance()?;
        }

        let sentence_start = self.document_offset;
        self.document_offset = sentence_start
            .checked_add(text.chars().count() as u64)
            .ok_or_else(|| CliError::Corpus("document character offset overflow".into()))?;
        let spans: Option<Vec<_>> = (0..words.len())
            .map(|index| words.char_span(index))
            .collect();
        let located = spans.as_deref().unwrap_or_default();
        let mut labels: BTreeMap<usize, Vec<CompactString>> = BTreeMap::new();
        let mut label_bytes = 0usize;
        while self
            .next
            .as_ref()
            .is_some_and(|label| label.document == document && label.start < self.document_offset)
        {
            let label = self.next.take().expect("the row is in this sentence");
            let start = label.start - sentence_start;
            let end = label.end - sentence_start;
            let index = located.partition_point(|span| u64::from(span.end) <= start);
            if let Some(span) = located
                .get(index)
                .filter(|span| u64::from(span.start) < end)
            {
                if u64::from(span.start) == start
                    && u64::from(span.end) == end
                    && located
                        .get(index + 1)
                        .is_none_or(|next| u64::from(next.start) >= end)
                {
                    self.counts.matched += 1;
                    label_bytes = label_bytes.saturating_add(label.value.len() + 32);
                    if label_bytes > max_tokenized_bytes {
                        return Err(CliError::Corpus(
                            "standoff labels exceed the tokenized-byte limit for one sentence"
                                .into(),
                        ));
                    }
                    labels.entry(index).or_default().push(label.value);
                } else {
                    self.counts.partial += 1;
                }
            } else {
                self.counts.unmatched += 1;
            }
            self.advance()?;
        }
        let mut cells = Vec::new();
        for index in 0..words.len() {
            for (key, kind) in projection.keys().iter().zip(projection.kinds()) {
                let value = if key == &self.key {
                    ProjectedAttributeValue::string_set(labels.remove(&index).unwrap_or_default())
                } else {
                    match words.value_key(index, key) {
                        Some(AttributeValueRef::Scalar(value)) => {
                            ProjectedAttributeValue::scalar(value)
                        }
                        Some(AttributeValueRef::StringSet(values)) => {
                            ProjectedAttributeValue::string_set(values.iter().cloned())
                        }
                        None if *kind == AttributeKind::StringSet => {
                            ProjectedAttributeValue::string_set(std::iter::empty::<CompactString>())
                        }
                        None => ProjectedAttributeValue::missing_scalar(),
                    }
                };
                cells.push(value);
            }
        }
        let projected =
            BoundTokenSentence::from_projected_attribute_values(projection, words.len(), cells)
                .map_err(CliError::corpus)?
                .with_spans(words.spans().to_vec())
                .map_err(CliError::Corpus)?
                .with_char_offsets(spans.map(Arc::new));
        if projected.resident_bytes().map_err(CliError::corpus)? > max_tokenized_bytes {
            return Err(CliError::Corpus(
                "labeled sentence exceeds the tokenized-byte limit".into(),
            ));
        }
        Ok(projected)
    }

    pub(crate) fn finish(mut self) -> Result<AlignmentCounts, CliError> {
        while self.next.is_some() {
            self.counts.unmatched += 1;
            self.advance()?;
        }
        if self.digest != self.observed.finalize() {
            return Err(CliError::InvalidArgs(
                "--token-labels file changed while preparing the corpus".into(),
            ));
        }
        Ok(self.counts)
    }
}
