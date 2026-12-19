//! Structural tests for `patterns/constructions/correlative-concord.lx`.
//!
//! Raw `examples:` claims run in `catalog_examples.rs`; this test checks the
//! `_gap`/`_look` pairing across all constructions.

use lingrep_core::fsm::{CompileLimits, PatternSource, compile_catalog};

fn compile_fixture() -> lingrep_core::fsm::CompileOutput {
    compile_catalog(
        PatternSource::named(
            "patterns/constructions/correlative-concord.lx",
            include_str!("../../../patterns/constructions/correlative-concord.lx"),
        ),
        CompileLimits::default(),
    )
    .expect("concord lingrep patterns must compile strictly")
}

#[test]
fn every_construction_carries_both_spellings() {
    let matcher = compile_fixture().matcher;
    let names: Vec<&str> = matcher
        .patterns()
        .keys()
        .map(compact_str::CompactString::as_str)
        .collect();
    assert_eq!(names.len(), 12, "six constructions, two spellings each");

    for name in &names {
        let (stem, spelling) = name
            .rsplit_once('_')
            .expect("every concord pattern name carries a spelling suffix");
        assert!(
            matches!(spelling, "gap" | "look"),
            "{name} must end in _gap or _look"
        );
        let sibling = match spelling {
            "gap" => format!("{stem}_look"),
            _ => format!("{stem}_gap"),
        };
        assert!(
            names.contains(&sibling.as_str()),
            "{name} has no paired spelling {sibling}"
        );
    }
}
