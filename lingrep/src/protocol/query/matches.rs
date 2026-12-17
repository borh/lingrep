use std::cell::{Cell, OnceCell};
use std::collections::BTreeMap;
use std::ops::Range;

use lingrep_cli_common::protocol::query::borrowed::{
    Captures as BorrowedCaptures, GraphBindings as BorrowedGraphBindings,
    LexicalMatch as BorrowedLexicalMatch,
};
use lingrep_core::fsm::RecordView;
#[cfg(feature = "bench-instrumentation")]
use lingrep_core::pipeline_work::{self, Counter};
use lingrep_core::token_match::{AttributeValueRef, SentenceSpan, TokenSequence};
use serde::{Serialize, Serializer};
use serde_json::value::{RawValue, to_raw_value};

use super::{CharSpan as ProtocolCharSpan, MatchEvidence, PublishedProjection, SourceSpan};

#[derive(Serialize)]
struct BorrowedMatchEnvelope<'a> {
    schema: &'static str,
    #[serde(rename = "type")]
    kind: &'static str,
    data: BorrowedMatchData<'a>,
}

lingrep_cli_common::define_match_data! {
    #[derive(Serialize)]
    struct BorrowedMatchData<'a> {
        text: &'a str;
        span_ids: BorrowedSpanIds<'a>, "BorrowedSpanIds::is_empty";
        whole_span_ids: BTreeMap<&'a str, Vec<u64>>;
        captures: BorrowedCaptures<'a>;
        graph_bindings: BorrowedGraphBindings<'a>, "BorrowedGraphBindings::is_empty";
        interpretations: &'a [lingrep_core::fsm::Interpretation], "<[_]>::is_empty";
        source_metadata: Option<&'a serde_json::Map<String, serde_json::Value>>;
        tokens: BorrowedTokenSlice<'a>;
        key: Option<BorrowedKeyFields<'a>>;
        lexical: Option<BorrowedLexicalMatch<'a>>;
        tags: BorrowedTags<'a>, "BorrowedTags::is_empty";
    }
}

struct BorrowedSpanIds<'a> {
    spans: &'a [SentenceSpan],
    start: usize,
    end: usize,
    has_any: bool,
}

impl BorrowedSpanIds<'_> {
    fn is_empty(&self) -> bool {
        !self.has_any
    }
}

impl Serialize for BorrowedSpanIds<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(None)?;
        for (id, span) in self.spans.iter().enumerate() {
            if span.start <= self.start && self.end <= span.end {
                seq.serialize_element(&(id as u64))?;
            }
        }
        seq.end()
    }
}

// A token's wire bytes depend only on its sentence, projection and index.
// Keep those inputs together so bytes cannot escape to a different projection.
pub(crate) struct ProjectedTokens<'a> {
    sentence: &'a dyn TokenSequence,
    projection: &'a PublishedProjection,
    encoded: Vec<OnceCell<Box<RawValue>>>,
    remaining: Cell<usize>,
}

impl<'a> ProjectedTokens<'a> {
    pub(crate) fn new(
        sentence: &'a dyn TokenSequence,
        projection: &'a PublishedProjection,
    ) -> Self {
        Self {
            sentence,
            projection,
            encoded: Vec::new(),
            remaining: Cell::new(0),
        }
    }

    pub(crate) fn sentence(&self) -> &'a dyn TokenSequence {
        self.sentence
    }

    pub(crate) fn reuse_overlaps(
        mut self,
        spans: impl Iterator<Item = Range<usize>>,
        context: usize,
    ) -> Self {
        // Two appearances per token did not amortize encoding into a separate
        // allocation on the POS catalog. Long sentences always stream directly.
        let len = self.sentence.len();
        if (1..=256).contains(&len) {
            let mut needed = 3 * len;
            for span in spans {
                let start = span.start.saturating_sub(context);
                let end = span.end.saturating_add(context).min(len);
                needed = needed.saturating_sub(end.saturating_sub(start));
                if needed == 0 {
                    self.encoded.resize_with(len, OnceCell::new);
                    self.remaining.set(64 * 1024);
                    break;
                }
            }
        }
        self
    }

    fn slice(&self, range: Range<usize>) -> BorrowedTokenSlice<'_> {
        BorrowedTokenSlice {
            tokens: self,
            range,
        }
    }
}

struct BorrowedTokenSlice<'a> {
    tokens: &'a ProjectedTokens<'a>,
    range: Range<usize>,
}

#[derive(Serialize)]
struct BorrowedTokenEvidence<'a> {
    index: u64,
    attributes: BorrowedTokenAttributes<'a>,
}

struct BorrowedTokenAttributes<'a> {
    sentence: &'a dyn TokenSequence,
    index: usize,
    projection: &'a PublishedProjection,
}

impl Serialize for BorrowedTokenAttributes<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        #[cfg(feature = "bench-instrumentation")]
        pipeline_work::add(Counter::JsonTokensEncoded, 1);
        let mut map = serializer.serialize_map(None)?;
        for key in self.projection.attributes() {
            if let Some(value) = self.sentence.value_key(self.index, key) {
                match value {
                    AttributeValueRef::Scalar(value) => {
                        map.serialize_entry(key.as_str(), value)?;
                    }
                    AttributeValueRef::StringSet(values) => {
                        map.serialize_entry(key.as_str(), values)?;
                    }
                }
            }
        }
        map.end()
    }
}

impl Serialize for BorrowedTokenSlice<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.range.len()))?;
        for index in self.range.clone() {
            let token = BorrowedTokenEvidence {
                index: index as u64,
                attributes: BorrowedTokenAttributes {
                    sentence: self.tokens.sentence,
                    index,
                    projection: self.tokens.projection,
                },
            };
            let Some(slot) = self.tokens.encoded.get(index) else {
                seq.serialize_element(&token)?;
                continue;
            };
            if let Some(json) = slot.get() {
                #[cfg(feature = "bench-instrumentation")]
                pipeline_work::add(Counter::JsonTokensReused, 1);
                seq.serialize_element(json)?;
            } else if self.tokens.remaining.get() == 0 {
                seq.serialize_element(&token)?;
            } else {
                let json = to_raw_value(&token).map_err(serde::ser::Error::custom)?;
                seq.serialize_element(&json)?;
                let available = self.tokens.remaining.get();
                if json.get().len() <= available {
                    self.tokens.remaining.set(available - json.get().len());
                    slot.set(json).expect("empty token slot");
                } else {
                    self.tokens.remaining.set(0);
                }
            }
        }
        seq.end()
    }
}

enum BorrowedKeyFields<'a> {
    Scalar(&'a [lingrep_core::fsm::ProjectedKeyField]),
    Lexical(&'a [lingrep_core::fsm::LexicalProjectedKeyField]),
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum BorrowedKeyField<'a> {
    Scalar { name: &'a str, value: &'a str },
    List { name: &'a str, values: &'a [String] },
}

impl Serialize for BorrowedKeyFields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        match self {
            Self::Scalar(fields) => {
                let mut seq = serializer.serialize_seq(Some(fields.len()))?;
                for field in *fields {
                    seq.serialize_element(&BorrowedKeyField::Scalar {
                        name: field.name.as_str(),
                        value: field.value.as_str(),
                    })?;
                }
                seq.end()
            }
            Self::Lexical(fields) => {
                let mut seq = serializer.serialize_seq(Some(fields.len()))?;
                for field in *fields {
                    let borrowed = match &field.value {
                        lingrep_core::fsm::LexicalProjectedKeyValue::Scalar(value) => {
                            BorrowedKeyField::Scalar {
                                name: field.name.as_str(),
                                value: value.as_str(),
                            }
                        }
                        lingrep_core::fsm::LexicalProjectedKeyValue::Segments(values) => {
                            BorrowedKeyField::List {
                                name: field.name.as_str(),
                                values: values.as_slice(),
                            }
                        }
                    };
                    seq.serialize_element(&borrowed)?;
                }
                seq.end()
            }
        }
    }
}

struct BorrowedTags<'a>(&'a [(compact_str::CompactString, String)]);

impl BorrowedTags<'_> {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Serialize)]
struct BorrowedTagField<'a> {
    name: &'a str,
    value: &'a str,
}

impl Serialize for BorrowedTags<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for (name, value) in self.0 {
            seq.serialize_element(&BorrowedTagField {
                name: name.as_str(),
                value: value.as_str(),
            })?;
        }
        seq.end()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn borrowed_match_envelope<'a>(
    sequence: u64,
    record: &'a RecordView<'a>,
    location: &'a lingrep_core::execution::SentenceLocation,
    tokens: &'a ProjectedTokens<'a>,
    start: usize,
    end: usize,
    requested_context: usize,
    surface: &'a str,
    char_span: Option<ProtocolCharSpan>,
    published_graph_keys: Option<&'a [lingrep_core::token_match::AttributeKey]>,
    evidence: Option<MatchEvidence>,
) -> impl Serialize + 'a {
    let sentence = tokens.sentence;
    let spans = sentence.spans();
    let mut has_span_ids = false;
    let mut whole_span_ids = BTreeMap::<&'a str, Vec<u64>>::new();
    for (id, span) in spans.iter().enumerate() {
        if span.start <= record.start && record.end <= span.end {
            has_span_ids = true;
            if (span.start, span.end) == (record.start, record.end) {
                whole_span_ids
                    .entry(span.kind.as_str())
                    .or_default()
                    .push(id as u64);
            }
        }
    }
    let left = start.saturating_sub(requested_context)..start;
    let right = end..end.saturating_add(requested_context).min(sentence.len());
    BorrowedMatchEnvelope {
        schema: crate::protocol::query::SCHEMA,
        kind: "match",
        data: BorrowedMatchData {
            definition: Some(record.definition),
            witnesses: record
                .witnesses
                .iter()
                .map(|w| crate::protocol::query::MatchWitness {
                    source_span: Some(SourceSpan {
                        start: u64::from(w.source_span.start),
                        end: u64::from(w.source_span.end),
                    }),
                    context_before: (w.context_before > 0).then_some(w.context_before as u64),
                    context_after: (w.context_after > 0).then_some(w.context_after as u64),
                    kind: Some(w.kind),
                    name: w.name.to_string(),
                    site: w.site.to_string(),
                    span: SourceSpan {
                        start: w.start as u64,
                        end: w.end as u64,
                    },
                    value: w.value.as_ref().map(ToString::to_string),
                })
                .collect(),
            sequence,
            pattern: record.pattern,
            span: SourceSpan {
                start: record.start as u64,
                end: record.end as u64,
            },
            span_ids: BorrowedSpanIds {
                spans,
                start: record.start,
                end: record.end,
                has_any: has_span_ids,
            },
            whole_span_ids,
            char_span,
            captures: BorrowedCaptures {
                captures: record.captures,
                sentence,
                omit_absent_char_span: true,
            },
            graph_bindings: BorrowedGraphBindings {
                bindings: record.graph_bindings,
                published: published_graph_keys,
            },
            interpretations: record.interpretations,
            corpus_sentence_ordinal: location.corpus_sentence_ordinal,
            source_name: location.source_name.as_ref(),
            source_metadata: location.source_metadata.as_deref(),
            document_ordinal: location.document_ordinal,
            document_sentence_ordinal: location.document_sentence_ordinal,
            surface,
            tokens: tokens.slice(start..end),
            left_context: (requested_context != 0).then_some(tokens.slice(left)),
            right_context: (requested_context != 0).then_some(tokens.slice(right)),
            unit: record.unit,
            key: record
                .key
                .map(BorrowedKeyFields::Scalar)
                .or_else(|| record.lexical_key.map(BorrowedKeyFields::Lexical)),
            lexical: record.lexical.map(Into::into),
            tags: BorrowedTags(record.tags),
            evidence,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingrep_core::token_match::{
        AttributeKind, BoundTokenSentence, ProjectedAttributeValue as Value, SchemaAttribute,
        TokenSchema,
    };

    #[test]
    fn overlapping_slices_keep_projection_order_and_escape_each_value_once() {
        let schema = TokenSchema::new([
            SchemaAttribute::new("text", AttributeKind::Scalar).unwrap(),
            SchemaAttribute::new("dep.enhanced", AttributeKind::StringSet).unwrap(),
            SchemaAttribute::new("dep.rel", AttributeKind::Scalar).unwrap(),
        ])
        .unwrap();
        let columns = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_attribute_values(
            &columns,
            2,
            vec![
                Value::scalar("猫\n\"\\"),
                Value::string_set(["9:猫", "2:\"a"]),
                Value::missing_scalar(),
                Value::scalar("犬"),
                Value::string_set(["0:root"]),
                Value::scalar("root"),
            ],
        )
        .unwrap();
        let projection = PublishedProjection::new(schema.keys());
        let direct = ProjectedTokens::new(&sentence, &projection);
        let twice = ProjectedTokens::new(&sentence, &projection)
            .reuse_overlaps([0..1, 0..2, 1..2].into_iter(), 0);
        assert!(twice.encoded.is_empty());
        let spans = [0..1, 0..2, 1..2, 0..2];
        let cached =
            ProjectedTokens::new(&sentence, &projection).reuse_overlaps(spans.into_iter(), 0);
        let render = |range: Range<usize>| {
            let bytes = serde_json::to_string(&cached.slice(range.clone())).unwrap();
            assert_eq!(bytes, serde_json::to_string(&direct.slice(range)).unwrap());
            bytes
        };
        let first =
            r#"{"index":0,"attributes":{"dep.enhanced":["2:\"a","9:猫"],"text":"猫\n\"\\"}}"#;
        let second =
            r#"{"index":1,"attributes":{"dep.enhanced":["0:root"],"dep.rel":"root","text":"犬"}}"#;
        assert_eq!(render(0..1), format!("[{first}]"));
        assert_eq!(render(0..2), format!("[{first},{second}]"));
        assert_eq!(render(1..2), format!("[{second}]"));
        assert_eq!(render(0..2), format!("[{first},{second}]"));
        assert!(matches!(&cached.encoded[..], [a,b] if a.get().is_some() && b.get().is_some()));
    }

    #[test]
    fn oversized_token_streams_without_retaining_its_json() {
        let schema = TokenSchema::from_keys(["text"]).unwrap();
        let columns = schema
            .bind_projection(schema.keys().iter().cloned())
            .unwrap();
        let sentence = BoundTokenSentence::from_projected_values(
            &columns,
            1,
            vec![Some("猫".repeat(65536).into())],
        )
        .unwrap();
        let projection = PublishedProjection::new(schema.keys());
        let direct = ProjectedTokens::new(&sentence, &projection);
        let cached = ProjectedTokens::new(&sentence, &projection)
            .reuse_overlaps([0..1, 0..1, 0..1].into_iter(), 0);
        let expected = serde_json::to_vec(&direct.slice(0..1)).unwrap();
        for _ in 0..2 {
            assert_eq!(serde_json::to_vec(&cached.slice(0..1)).unwrap(), expected);
            assert!(cached.encoded[0].get().is_none());
        }
    }
}
