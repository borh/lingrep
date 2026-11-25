pub use lingrep_cli_common::protocol::diagnostic::*;

pub(crate) fn contract() -> super::discovery::ContractSpec {
    use super::discovery::{Channel, StreamShape, json_contract};
    json_contract::<DiagnosticEnvelope>(
        super::ContractId::Diagnostic,
        &["ling"],
        "Typed invocation, catalog, input, execution, and output diagnostics.",
        StreamShape::Repeated {
            events: &["diagnostic"],
        },
        Channel::Stderr,
        "Occurrence order.",
        "Every emitted diagnostic is independently complete.",
        "A closed diagnostic pipe is an output failure.",
        "Errors accompany exit 1 or 2; warnings do not change exit status.",
        &[],
    )
}
