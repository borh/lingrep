use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = super::ContractId::Doctor.as_str();

pub(crate) fn contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamShape, json_contract};
    json_contract::<DoctorEnvelope>(
        super::ContractId::Doctor,
        &["doctor"],
        "Ordered results of the checks that the invocation's inputs select.",
        StreamShape::Single {
            events: &["doctor"],
        },
        Channel::Stdout,
        "Dictionary, analyzer, catalog, corpus, binding, then analyzer identity comparison.",
        "Without --corpus or --analyzer-config, the default dictionary is probed. \
         An explicit bundle is verified, and --probe-text also runs its analyzer. \
         A supplied catalog binds against the corpus or the selected bundle schema. \
         A corpus and bundle are compared when both probes pass.",
        "A closed pipe is a machine-output failure.",
        "0 all selected probes pass, 1 any probe or output fails, 2 invalid invocation.",
        &["doctor/explicit-inputs"],
    )
}

define_protocol_envelope!(
    pub struct DoctorEnvelope(DoctorEvent::Doctor(DoctorData)),
    schema = SCHEMA,
    extra_derives = [Eq],
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DoctorEvent {
    Doctor(DoctorData),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DoctorData {
    /// True when every probe in `probes` passed; `probes` holds only the checks
    /// that the invocation's inputs selected.
    pub ready: bool,
    pub probes: Vec<ProbeData>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProbeData {
    pub name: String,
    pub ok: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProbeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<ProbeEvidence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProbeKind {
    Dictionary,
    Analyzer,
    AnalyzerIdentity,
    Catalog,
    Corpus,
    /// The catalog bound against the corpus's stored token schema — the
    /// `/v3` addition, and the reason for the version.
    Binding,
}

/// One referenced attribute the corpus's schema does not carry, named with
/// its referencing definitions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UnavailableBindingAttribute {
    pub attribute: String,
    /// Empty for attributes referenced only by catalog configuration.
    pub definitions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProbeEvidence {
    Dictionary {
        blake3: String,
    },
    Analyzer {
        analyzer: Box<super::query::AnalyzerRun>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sentences: Option<u64>,
    },
    AnalyzerIdentity {
        corpus_identity: String,
        configured_identity: String,
        differences: Vec<String>,
    },
    Catalog {
        fingerprint: String,
        definition_count: u64,
        warning_count: u64,
    },
    Corpus {
        source_identity: String,
        analysis_identity: String,
        token_schema_identity: String,
        document_count: u64,
        sentence_count: u64,
        token_count: u64,
    },
    Binding {
        /// Referenced attributes the corpus cannot supply. The catalog still
        /// binds; positive tests over them match nothing there.
        unavailable: Vec<UnavailableBindingAttribute>,
        /// Keys whose absence fails the bind outright — dependency `where`
        /// clause edges. Non-empty means the probe failed.
        required_missing: Vec<String>,
    },
}
