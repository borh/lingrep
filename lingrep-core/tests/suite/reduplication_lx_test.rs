//! Required-attribute projection checks for `patterns/constructions/reduplication.lx`.

use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};
use lingrep_core::token_match::TokenAttributeIndex;

fn compile_fixture() -> lingrep_core::fsm::CompileOutput {
    compile_catalog(
        PatternSource::named(
            "patterns/constructions/reduplication.lx",
            include_str!("../../../patterns/constructions/reduplication.lx"),
        ),
        CompileLimits::default(),
    )
    .expect("reduplication lingrep patterns must compile strictly")
}

#[test]
fn projection_attributes_reach_the_catalog_projection() {
    let matcher = compile_fixture().matcher;
    let attributes = matcher.required_attributes();
    for attribute in [TokenAttributeIndex::Kana, TokenAttributeIndex::OrthBase] {
        assert!(
            attributes.contains(&attribute.into()),
            "{attribute:?} is only mentioned by a projection and must still be required: \
             {attributes:?}"
        );
    }
}
