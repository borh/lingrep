use serde::{Deserialize, Serialize};

use super::query::SourceSpan;

pub const SCHEMA: &str = "lingrep.diagnostic/v1";

/// Diagnostic code for the sentence resource exhausted during matching.
pub fn sentence_limit_code(resource: lingrep_core::fsm::SentenceResource) -> &'static str {
    use lingrep_core::fsm::SentenceResource::*;
    match resource {
        CandidateSteps | CandidateBytes | ValueSteps | ValueBytes => "candidate_search_limit",
        InterpretationSteps | InterpretationBytes => "interpretation_limit",
        GraphSteps | GraphBytes | GraphDepth | GraphAssignments => "graph_assignment_limit",
    }
}

crate::define_protocol_envelope!(
    pub struct DiagnosticEnvelope(DiagnosticEvent),
    schema = SCHEMA,
    error = "wrong diagnostic schema",
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DiagnosticEvent {
    Diagnostic(DiagnosticData),
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticStage {
    Invocation,
    Catalog,
    Input,
    Matching,
    Aggregation,
    Output,
    #[default]
    Unknown,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    #[default]
    Error,
    Warning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetryPolicy {
    Safe,
    AfterChange,
    Unsafe,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DiagnosticLocation {
    pub source_name: Option<String>,
    pub source_span: Option<SourceSpan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    pub corpus_sentence_ordinal: Option<u64>,
    pub token_index: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RelatedDiagnosticLocation {
    pub message: String,
    pub location: DiagnosticLocation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DiagnosticData {
    pub run_id: Option<String>,
    /// Records input observed before a direct scan failed or was interrupted;
    /// it does not identify a complete corpus.
    pub observed_input_digest: Option<String>,
    pub stage: DiagnosticStage,
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryPolicy>,
    pub location: Option<DiagnosticLocation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_locations: Vec<RelatedDiagnosticLocation>,
}

impl DiagnosticLocation {
    #[must_use]
    pub fn compiler(location: &lingrep_core::fsm::DiagnosticLocation) -> Self {
        let span = location.byte_range();
        Self {
            source_name: Some(location.source_name().into()),
            source_span: Some(SourceSpan {
                start: span.start as u64,
                end: span.end as u64,
            }),
            line: Some(location.line() as u64),
            column: Some(location.column() as u64),
            corpus_sentence_ordinal: None,
            token_index: None,
        }
    }
}

impl DiagnosticData {
    /// A catalog-stage record of a compiler diagnostic, with no run
    /// identity, suggestions, usage or retry policy.
    #[must_use]
    pub fn catalog(diagnostic: &lingrep_core::fsm::Diagnostic) -> Self {
        Self {
            run_id: None,
            observed_input_digest: None,
            stage: DiagnosticStage::Catalog,
            severity: match diagnostic.severity() {
                lingrep_core::fsm::DiagnosticSeverity::Error => DiagnosticSeverity::Error,
                lingrep_core::fsm::DiagnosticSeverity::Warning => DiagnosticSeverity::Warning,
            },
            code: diagnostic.code().as_str().into(),
            message: diagnostic.message.clone(),
            suggestions: Vec::new(),
            usage: None,
            retry: None,
            location: Some(DiagnosticLocation::compiler(diagnostic.location())),
            related_locations: diagnostic
                .related_locations()
                .iter()
                .map(|related| RelatedDiagnosticLocation {
                    message: related.message().into(),
                    location: DiagnosticLocation::compiler(related.location()),
                })
                .collect(),
        }
    }
}
