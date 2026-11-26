use lingrep_corpus::mining::{MiningEnvelope, significance::SignificanceManifest};

use super::ContractId;
use super::discovery::{Channel, ContractSpec, StreamShape, json_contract};

pub const SCHEMA: &str = ContractId::Mine.as_str();

pub(crate) fn contract() -> ContractSpec {
    json_contract::<MiningEnvelope>(
        ContractId::Mine,
        &["mine"],
        "Manifest of a sequence discovery or fixed-sequence count bundle.",
        StreamShape::Single {
            events: &["bundle"],
        },
        Channel::Stdout,
        "One manifest after the bundle is committed.",
        "The scope, support unit mapping, sequence limits and component digests.",
        "A closed pipe after publication is a committed-output failure.",
        "0 published, 1 runtime/output failure, 2 invocation failure, 128+signal on cancellation.",
        &[],
    )
}

pub(crate) fn significance_contract() -> ContractSpec {
    json_contract::<SignificanceManifest>(
        ContractId::MineSignificance,
        &["mine-significance"],
        "Manifest of a completed stratified permutation test over mined sequences.",
        StreamShape::Single {
            events: &["bundle"],
        },
        Channel::Stdout,
        "One manifest after the bundle is committed.",
        "The full candidate family, label assignment, permutation parameters and component digests.",
        "A closed pipe after publication is a committed-output failure.",
        "0 published, 1 runtime/output failure, 2 invocation failure, 128+signal on cancellation.",
        &[],
    )
}
