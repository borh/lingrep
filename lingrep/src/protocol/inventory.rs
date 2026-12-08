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
