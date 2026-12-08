use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ContractId;

pub const SCHEMA: &str = ContractId::Dictionary.as_str();

pub(crate) fn contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamShape, json_contract};
    json_contract::<DictionaryEnvelope>(
        ContractId::Dictionary,
        &["dictionary install"],
        "Installed dictionary path, size, digest and license.",
        StreamShape::Single {
            events: &["installed"],
        },
        Channel::Stdout,
        "One record after the dictionary is in place.",
        "Only a dictionary whose BLAKE3 matched the pinned digest.",
        "A machine output failure after installation leaves the installed file in place.",
        "0 installed or already present, 1 download, digest or filesystem failure, 2 invalid invocation.",
        &[],
    )
}

define_protocol_envelope!(
    pub struct DictionaryEnvelope(DictionaryEvent::Installed(InstalledData)),
    schema = SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DictionaryEvent {
    Installed(InstalledData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InstalledData {
    pub name: String,
    pub path: String,
    pub bytes: u64,
    pub blake3: String,
    pub license: String,
    /// The file was already installed with the pinned digest, so nothing was
    /// downloaded.
    pub already_present: bool,
    /// The installed file is the one `ling` loads when neither `--dict-path`
    /// nor `LINGREP_DICTIONARY_PATH` names a dictionary.
    pub default: bool,
}

pub const CATALOG_SCHEMA: &str = ContractId::DictionaryCatalog.as_str();
pub const SEARCH_SCHEMA: &str = ContractId::DictionarySearch.as_str();

define_protocol_envelope!(
    pub struct DictionaryCatalogEnvelope(DictionaryCatalogEvent),
    schema = CATALOG_SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DictionaryCatalogEvent {
    Edition(EditionData),
    Inspection(InspectionData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EditionData {
    pub name: String,
    pub file_name: String,
    pub license: String,
    pub blake3: String,
    pub default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InspectionData {
    pub path: String,
    pub bytes_on_disk: u64,
    pub blake3: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    pub feature_columns: Vec<String>,
}

pub(crate) fn catalog_contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamShape, json_contract};
    json_contract::<DictionaryCatalogEnvelope>(
        ContractId::DictionaryCatalog,
        &["dictionary list", "dictionary inspect"],
        "Packaged UniDic editions and the identity of a selected dictionary file.",
        StreamShape::Repeated {
            events: &["edition", "inspection"],
        },
        Channel::Stdout,
        "Packaged edition order, or one inspection of the selected file.",
        "Lists every packaged edition, or inspects the selected local file.",
        "A closed pipe is a machine-output failure.",
        "0 complete, 1 input or output failure, 2 invalid invocation.",
        &["dictionary/list", "dictionary/inspect"],
    )
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum SearchField {
    Surface,
    Lemma,
    Reading,
    Pronunciation,
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum SearchMatch {
    Exact,
    Prefix,
    Contains,
}

define_protocol_envelope!(
    pub struct DictionarySearchEnvelope(DictionarySearchEvent),
    schema = SEARCH_SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DictionarySearchEvent {
    Run(SearchRun),
    Entry(SearchEntry),
    Complete(SearchComplete),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchRun {
    pub dictionary: InspectionData,
    pub query: String,
    pub field: SearchField,
    pub comparison: SearchMatch,
    pub limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_token: Option<DictionaryCorpusToken>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchEntry {
    pub surface: String,
    pub lexicon: Lexicon,
    pub word_id: u32,
    pub features: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_query: Option<DictionaryCorpusQuery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches_token_lemmaid: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DictionaryCorpusToken {
    pub artifact: std::path::PathBuf,
    pub analysis: String,
    pub corpus_sentence_ordinal: u64,
    pub token_index: usize,
    pub surface: String,
    pub lemmaid: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DictionaryCorpusQuery {
    pub artifact: std::path::PathBuf,
    pub pattern: String,
    pub attribute: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Lexicon {
    System,
    User,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchComplete {
    pub returned: u64,
    pub limited: bool,
}

pub(crate) fn search_contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamPhase, StreamShape, json_contract};

    json_contract::<DictionarySearchEnvelope>(
        ContractId::DictionarySearch,
        &["dictionary search", "dictionary candidates"],
        "Stored UniDic entries selected by a literal field search or a prepared token.",
        StreamShape::Phased {
            phases: &[
                StreamPhase {
                    name: "run",
                    events: &["run"],
                    min: 1,
                    max: Some(1),
                },
                StreamPhase {
                    name: "entries",
                    events: &["entry"],
                    min: 0,
                    max: None,
                },
                StreamPhase {
                    name: "completion",
                    events: &["complete"],
                    min: 1,
                    max: Some(1),
                },
            ],
        },
        Channel::Stdout,
        "System lexicon then user lexicon, in word ID order.",
        "The completion record reports whether more entries matched after the limit.",
        "A closed pipe is a machine-output failure.",
        "0 complete, 1 input or output failure, 2 invalid invocation.",
        &["dictionary/search"],
    )
}
