//! The JSON representations of saved questions.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const QUESTION_V1: &str = "lingrep.question/v1";
pub const QUESTION_V2: &str = "lingrep.question/v2";

/// The answer fields describe corpus and catalog selections independently of
/// machine-local paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub format: String,
    pub catalog: Catalog,
    /// If omitted, the reader must supply a corpus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus: Option<CorpusReference>,
    /// The scope clause, in `--where` syntax.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Use `keep` or `longest`. If omitted, apply the catalog's overlap policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlaps: Option<String>,
    /// Require the word-vector table with this hexadecimal BLAKE3 digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vectors_blake3: Option<String>,
    /// If omitted, use every sentence in scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<Sample>,
    /// Zero-based sentence ordinals to exclude. Requires `corpus.analysis`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_sentences: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_by: Option<GroupBy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<Contrast>,
    /// Reader-specific settings that do not affect the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub source: String,
    /// Published pattern name. If omitted, select every published pattern.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CorpusReference {
    pub name: String,
    /// If set, require this hexadecimal analysis identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<String>,
    /// Document ordinal in the pinned analysis. If omitted, use all documents in scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<u64>,
}

/// Compare documents selected by `where` with documents selected by `versus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Contrast {
    /// A clause in `--where` syntax; absent selects every document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versus: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sample {
    /// Sentences kept per million, from 1 to 1,000,000.
    pub rate_per_million: u32,
    #[serde(default)]
    pub seed: u64,
    /// Sample whole stored token blocks instead of single sentences.
    #[serde(default)]
    pub blocks: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GroupBy {
    Document,
    Section,
    TokenWidth,
    /// A sentence span kind, as for `--by-span`.
    Span {
        span: String,
    },
    /// Target window size in tokens, as for `--by-window`.
    Window {
        sentences: u64,
    },
    /// A metadata key such as `@document.year`, as for `--by-metadata`.
    Metadata {
        key: String,
    },
}

impl Catalog {
    /// The source with a missing final `.` supplied, as inline pattern text is read.
    #[must_use]
    pub fn normalized_source(&self) -> String {
        lingrep_core::fsm::normalize_inline_pattern(&self.source)
    }

    /// The published pattern the question selects. An empty name selects every
    /// published pattern, as an omitted one does.
    #[must_use]
    pub fn selected_pattern(&self) -> Option<&str> {
        self.pattern.as_deref().filter(|name| !name.is_empty())
    }
}

impl Question {
    /// Reads a v2 question, or a v1 document as the question UI saves it.
    ///
    /// # Errors
    ///
    /// Returns a message for malformed JSON, an unknown format, a missing
    /// field, or a v2 field this reader does not define.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        match value.get("format").and_then(serde_json::Value::as_str) {
            Some(QUESTION_V2) => serde_json::from_value(value).map_err(|error| error.to_string()),
            Some(QUESTION_V1) => Self::from_v1(value),
            Some(other) => Err(format!("unsupported question format '{other}'")),
            None => Err("the document has no `format` string".to_owned()),
        }
    }

    fn from_v1(value: serde_json::Value) -> Result<Self, String> {
        let serde_json::Value::Object(mut fields) = value else {
            return Err("the question is not a JSON object".to_owned());
        };
        let mut text = |key: &str| match fields.remove(key) {
            Some(serde_json::Value::String(text)) => Ok(text),
            _ => Err(format!("the v1 question has no `{key}` string")),
        };
        let source = text("source")?;
        let name = text("corpus")?;
        let analysis = Some(text("analysis")?).filter(|analysis| !analysis.is_empty());
        let scope = Some(text("where")?).filter(|clause| !clause.trim().is_empty());
        let mut optional = |key: &str| match fields.remove(key) {
            None => Ok(None),
            Some(serde_json::Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(format!("the v1 question's `{key}` is not a string")),
        };
        let vectors_blake3 = optional("vectors_blake3")?;
        let pattern = optional("pattern")?;
        let document = match fields.remove("document") {
            None => None,
            Some(ordinal) => Some(ordinal.as_u64().ok_or_else(|| {
                "the v1 question's `document` is not a document ordinal".to_owned()
            })?),
        };
        fields.remove("format");
        Ok(Self {
            format: QUESTION_V2.to_owned(),
            catalog: Catalog { source, pattern },
            corpus: Some(CorpusReference {
                name,
                analysis,
                document,
            }),
            scope,
            overlaps: None,
            vectors_blake3,
            sample: None,
            exclude_sentences: None,
            group_by: None,
            contrast: None,
            presentation: Some(fields),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_v1_document_reads_as_the_same_question_with_its_display_state_set_aside() {
        let question = Question::from_json(
            br#"{"format":"lingrep.question/v1","question":"q","source":"a := [upos=NOUN].",
                "corpus":"bccwj","analysis":"0586","where":" ","view":"{}","lines":20,
                "raw":"@document.year > 1"}"#,
        )
        .unwrap();
        assert_eq!(question.catalog.source, "a := [upos=NOUN].");
        let corpus = question.corpus.unwrap();
        assert_eq!(corpus.name, "bccwj");
        assert_eq!(corpus.analysis.as_deref(), Some("0586"));
        assert_eq!(question.scope, None);
        let presentation = question.presentation.unwrap();
        assert_eq!(presentation["lines"], 20);
        assert!(!presentation.contains_key("source"));
    }

    #[test]
    fn a_v2_field_this_reader_does_not_define_is_rejected() {
        let error = Question::from_json(
            br#"{"format":"lingrep.question/v2","catalog":{"source":"a := [upos=NOUN]."},
                "corpus":{"name":"bccwj"},"weighting":{"rate":0.1}}"#,
        )
        .unwrap_err();
        assert!(error.contains("weighting"), "{error}");
    }
}
