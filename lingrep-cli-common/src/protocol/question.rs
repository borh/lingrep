//! The saved question: a catalogue asked of a corpus under a scope.

use serde::{Deserialize, Serialize};

pub const QUESTION_V1: &str = "lingrep.question/v1";
pub const QUESTION_V2: &str = "lingrep.question/v2";

/// What is asked. Two equal questions over the same corpus analysis have the
/// same answer, so nothing here may name a file or depend on the reader's
/// machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub format: String,
    pub catalogue: Catalogue,
    pub corpus: CorpusReference,
    /// The scope clause, in `--where` syntax.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// `keep` or `longest`; absent applies the catalogue's policy block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlaps: Option<String>,
    /// How a reader displayed the answer. It does not change the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    /// The complete `.lx` source text.
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CorpusReference {
    /// The corpus name, which a reader resolves to an artifact.
    pub name: String,
    /// The analysis identity the question was asked of, in hexadecimal. A
    /// reader that resolves `name` to a different analysis must not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<String>,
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

    /// v1 is one flat record of strings and numbers. `source`, `corpus`,
    /// `analysis` and `where` are the question; the rest is presentation.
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
        fields.remove("format");
        Ok(Self {
            format: QUESTION_V2.to_owned(),
            catalogue: Catalogue { source },
            corpus: CorpusReference { name, analysis },
            scope,
            overlaps: None,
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
                "corpus":"bccwj","analysis":"0586","where":" ","view":"{}","lines":20}"#,
        )
        .unwrap();
        assert_eq!(question.catalogue.source, "a := [upos=NOUN].");
        assert_eq!(question.corpus.name, "bccwj");
        assert_eq!(question.corpus.analysis.as_deref(), Some("0586"));
        assert_eq!(question.scope, None);
        let presentation = question.presentation.unwrap();
        assert_eq!(presentation["lines"], 20);
        assert!(!presentation.contains_key("source"));
    }

    #[test]
    fn a_v2_field_this_reader_does_not_define_is_rejected() {
        let error = Question::from_json(
            br#"{"format":"lingrep.question/v2","catalogue":{"source":"a := [upos=NOUN]."},
                "corpus":{"name":"bccwj"},"sample":{"rate":0.1}}"#,
        )
        .unwrap_err();
        assert!(error.contains("sample"), "{error}");
    }
}
