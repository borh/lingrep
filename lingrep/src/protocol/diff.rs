pub use lingrep_cli_common::protocol::diff::*;

pub(crate) fn contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamPhase, StreamShape, json_contract};
    json_contract::<DiffEnvelope>(
        super::ContractId::Diff,
        &["diff"],
        "Occurrences shared by two `ling matches` runs over one corpus, and those only one run has.",
        StreamShape::Phased {
            phases: const {
                &[
                    StreamPhase::RUN,
                    StreamPhase::many("definitions", &["definition", "occurrence"]),
                    StreamPhase::COMPLETE,
                ]
            },
        },
        Channel::Stdout,
        "Definition pairs by name; each pair's occurrences follow it in corpus order, A-only before B-only.",
        "The sentences both runs scanned, stated in the run event; at most --examples occurrences per pair and side.",
        "A closed pipe is a machine-output failure.",
        "0 compared, with or without differences; 1 unreadable file or output failure; 2 invocation failure or runs that cannot be compared.",
        &[],
    )
}
