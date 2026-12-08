use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use super::ContractId;
use super::discovery::{Channel, ContractSpec, StreamShape, json_contract};

pub const CORPUS_NAMES_SCHEMA: &str = ContractId::CorpusNames.as_str();
pub const ANALYZER_PACKAGES_SCHEMA: &str = ContractId::AnalyzerPackages.as_str();

define_protocol_envelope!(
    pub struct CorpusNamesEnvelope(CorpusNamesEvent::Corpus(CorpusNameData)),
    schema = CORPUS_NAMES_SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum CorpusNamesEvent {
    Corpus(CorpusNameData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CorpusNameData {
    pub name: String,
    pub artifact: Option<PathBuf>,
    pub analysis: Option<String>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

pub(crate) fn corpus_names_contract() -> ContractSpec {
    json_contract::<CorpusNamesEnvelope>(
        ContractId::CorpusNames,
        &["corpus list"],
        "Saved corpus names and their last recorded artifacts.",
        StreamShape::Repeated {
            events: &["corpus"],
        },
        Channel::Stdout,
        "Corpus name order.",
        "One record per saved name, including unavailable artifacts.",
        "A closed pipe is a machine-output failure.",
        "0 listed, 1 read or output failure, 2 invalid invocation.",
        &["corpus/list"],
    )
}

define_protocol_envelope!(
    pub struct AnalyzerPackagesEnvelope(AnalyzerPackagesEvent::Language(AnalyzerLanguageData)),
    schema = ANALYZER_PACKAGES_SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum AnalyzerPackagesEvent {
    Language(AnalyzerLanguageData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AnalyzerLanguageData {
    pub provider: String,
    pub language: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub packages: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
}

pub(crate) fn analyzer_packages_contract() -> ContractSpec {
    json_contract::<AnalyzerPackagesEnvelope>(
        ContractId::AnalyzerPackages,
        &["analyzer packages"],
        "Analyzer languages, package choices and default processor packages.",
        StreamShape::Repeated {
            events: &["language"],
        },
        Channel::Stdout,
        "Language code order.",
        "All languages, or the selected language with package choices.",
        "A closed pipe is a machine-output failure.",
        "0 listed, 1 resource or output failure, 2 invalid invocation.",
        &["analyzer/packages"],
    )
}

pub(crate) fn question_contract() -> ContractSpec {
    json_contract::<lingrep_cli_common::protocol::question::Question>(
        ContractId::Question,
        &["question init"],
        "Editable saved question for ling question run.",
        StreamShape::Single { events: &[] },
        Channel::Stdout,
        "One JSON object.",
        "The catalog source and any question options.",
        "A closed pipe is a machine-output failure.",
        "0 written, 1 output failure, 2 invalid invocation.",
        &["question/init"],
    )
}

const CORPUS_HISTORY_SCHEMA: &str = ContractId::CorpusHistory.as_str();

define_protocol_envelope!(
    pub struct CorpusHistoryEnvelope(CorpusHistoryEvent),
    schema = CORPUS_HISTORY_SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum CorpusHistoryEvent {
    Resolution(CorpusResolution),
    Comparison(CorpusComparison),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CorpusResolution {
    pub selector: String,
    pub at_unix_seconds: u64,
    pub analysis: String,
    pub artifact: PathBuf,
    pub available: bool,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CorpusComparison {
    pub before: CorpusResolution,
    pub after: CorpusResolution,
    pub fields: Vec<CorpusComparisonField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CorpusComparisonField {
    pub field: String,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    pub comparison: ComparisonStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonStatus {
    Same,
    Changed,
    Unavailable,
    Partial,
}

pub(crate) fn corpus_history_contract() -> ContractSpec {
    json_contract::<CorpusHistoryEnvelope>(
        ContractId::CorpusHistory,
        &["corpus history"],
        "Recorded corpus resolutions and comparisons of their prepared artifacts.",
        StreamShape::Repeated {
            events: &["resolution", "comparison"],
        },
        Channel::Stdout,
        "Registration order or one comparison in argument order.",
        "Unavailable artifacts retain their recorded identity, path and timestamp.",
        "A closed pipe is a machine-output failure.",
        "0 complete, 1 read or output failure, 2 invalid invocation.",
        &[],
    )
}

const METADATA_VALUES_SCHEMA: &str = ContractId::MetadataValues.as_str();

define_protocol_envelope!(
    pub struct MetadataValuesEnvelope(MetadataValuesEvent::Values(MetadataValues)),
    schema = METADATA_VALUES_SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum MetadataValuesEvent {
    Values(MetadataValues),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MetadataValues {
    pub field: String,
    pub units: u64,
    pub missing: u64,
    pub truncated: bool,
    pub values: Vec<MetadataValueCount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MetadataValueCount {
    pub value: serde_json::Value,
    pub value_truncated: bool,
    pub list_member: bool,
    pub count: u64,
    pub example_ordinal: u64,
    pub where_clause: Option<String>,
}

pub(crate) fn metadata_values_contract() -> ContractSpec {
    json_contract::<MetadataValuesEnvelope>(
        ContractId::MetadataValues,
        &["corpus inspect"],
        "Exact typed value frequencies for a selected metadata field.",
        StreamShape::Single {
            events: &["values"],
        },
        Channel::Stdout,
        "Descending frequency, then JSON type, encoded value and list membership.",
        "Up to 50 values. A list member counts once per document or sentence.",
        "A closed pipe is a machine-output failure.",
        "0 complete, 1 read or output failure, 2 invalid invocation.",
        &[],
    )
}
