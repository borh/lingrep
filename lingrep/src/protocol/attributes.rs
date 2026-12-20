//! The `lingrep.attributes/v1` coverage stream.

use super::query::AnalyzerRun;
use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = super::ContractId::Attributes.as_str();

/// Aggregate run event emitted after all token counts are finalized.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum AttributesEvent {
    Scope(Box<ScopeData>),
    Coverage(CoverageData),
    Exclusion(ExclusionData),
    Projection(ProjectionData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScopeData {
    pub analyzer: AnalyzerRun,
    pub token_schema_identity: String,
    pub admitted_tokens: u64,
    pub admitted_sentences: u64,
    pub admitted_documents: u64,
    /// Present only when `--where` was given; `corpus` for a prepared run,
    /// `observed_prefix` for a limited direct one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<serde_json::Value>,
    /// Stable identity digest of the dictionary that produced these tokens.
    pub dictionary_identity: String,
    /// Fingerprint of the catalog that produced the exclusions; absent when no catalog was
    /// supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_fingerprint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CoverageData {
    pub attribute: String,
    /// Set to a value other than `*`.
    pub present: u64,
    /// Tokens with the explicit unspecified value `*`.
    pub unspecified: u64,
    pub absent: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ExclusionData {
    pub definition: String,
    pub attribute: String,
    pub source_name: String,
    pub declaration_line: usize,
    pub site_count: usize,
    pub reachable: bool,
    /// Admitted tokens on which the attribute is absent.
    pub absent_in_corpus: u64,
    /// `clean`, `exposed`, `inert`, or `unknown`.
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProjectionData {
    pub definition: String,
    pub attribute: String,
    pub source_name: String,
    pub declaration_line: usize,
    pub reachable: bool,
    pub missing_in_corpus: u64,
    pub empty_in_corpus: u64,
    pub status: String,
}

define_protocol_envelope!(
    pub struct AttributesEnvelope(AttributesEvent),
    schema = SCHEMA,
    extra_derives = [Eq],
);

pub(crate) fn contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamPhase, StreamShape, json_contract};
    json_contract::<AttributesEnvelope>(
        super::ContractId::Attributes,
        &["coverage"],
        "Attribute coverage, absence-sensitive exclusions and lexicon projections.",
        StreamShape::Phased {
            phases: const {
                &[
                    StreamPhase::once("scope", &["scope"]),
                    StreamPhase {
                        name: "coverage",
                        events: &["coverage"],
                        min: 1,
                        max: Some(u8::MAX as u64),
                    },
                    StreamPhase::many("exclusions", &["exclusion"]),
                    StreamPhase::many("projections", &["projection"]),
                ]
            },
        },
        Channel::Stdout,
        "One scope record, coverage in token-schema order, then exclusions, then projections. \
         Within each of the last two groups, records are sorted by source, line, definition and attribute.",
        "Every schema attribute has a coverage record. With a catalog, the stream also includes \
         absence-sensitive exclusions and one projection per attribute in each lexicon's `by` list.",
        "A closed pipe is a machine-output failure.",
        "0 complete, 1 runtime/output failure, 2 invocation failure, 128+signal on cancellation.",
        &["coverage/direct-root"],
    )
}
