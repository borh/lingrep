pub(crate) mod matches;
pub(crate) mod summary;

pub use lingrep_cli_common::protocol::query::*;

pub(crate) fn contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamPhase, StreamShape, json_contract};
    json_contract::<QueryEnvelope>(
        super::ContractId::Query,
        &["matches", "summarize"],
        "Canonical query run, definition, result, and completion records.",
        StreamShape::Phased {
            phases: &[
                StreamPhase {
                    name: "run",
                    events: &["run"],
                    min: 1,
                    max: Some(1),
                },
                StreamPhase {
                    name: "definitions",
                    events: &["definition"],
                    min: 0,
                    max: None,
                },
                StreamPhase {
                    name: "results",
                    events: &["match", "document", "section", "metadata_value", "summary"],
                    min: 0,
                    max: None,
                },
                StreamPhase {
                    name: "complete",
                    events: &["complete"],
                    min: 1,
                    max: Some(1),
                },
            ],
        },
        Channel::Stdout,
        "Canonical corpus and authored-definition order.",
        "Complete scan counts with full, retained, or prefix evidence as declared.",
        "A closed pipe is a machine-output failure.",
        "0 complete, 1 runtime/output failure, 2 invocation failure, 128+signal on cancellation.",
        &[
            "matches/catalog-file-direct-root",
            "summarize/catalog-file-direct-root",
        ],
    )
}
