// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic)]
//! Helpers shared across the result-policy test modules.

use crate::policy_compile_test::compile;
use compact_str::CompactString;
use lingrep_core::fsm::{
    AnchorPositions, AnchorSetDigest, CatalogPolicy, ClaimReport, CompiledCatalog, Diagnostic,
    DiagnosticSeverity, Match, Terminal, verify_anchor_claims,
};
use lingrep_core::testing::tokenize_japanese;
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};
use std::collections::BTreeMap;

pub(crate) fn matcher_for(source: &str) -> CompiledCatalog {
    compile(source)
        .expect("catalog under test must compile")
        .matcher
}

pub(crate) fn catalog_policy_for(source: &str) -> CatalogPolicy {
    matcher_for(source).catalog_policy().clone()
}

pub(crate) fn compile_errors(source: &str) -> Vec<Diagnostic> {
    match compile(source) {
        Ok(_) => panic!("expected compilation to fail: {source}"),
        Err(error) => error.diagnostics,
    }
}

pub(crate) fn compile_warnings(source: &str) -> Vec<Diagnostic> {
    compile(source)
        .expect("catalog under test must compile")
        .diagnostics
        .into_iter()
        .filter(|diagnostic| diagnostic.severity() == DiagnosticSeverity::Warning)
        .collect()
}

pub(crate) fn tokens_with_pos(tags: &[&str]) -> Vec<TokenInfo> {
    tags.iter()
        .map(|tag| {
            let mut token = TokenInfo::default();
            token.set(TokenAttributeIndex::Pos, (*tag).into());
            token
        })
        .collect()
}

pub(crate) fn tokens_with_orth(words: &[&str]) -> Vec<TokenInfo> {
    words
        .iter()
        .copied()
        .map(lingrep_core::testing::token)
        .collect()
}

pub(crate) fn tokens_with_orth_and_pos(pairs: &[(&str, &str)]) -> Vec<TokenInfo> {
    pairs
        .iter()
        .map(|(orth, pos)| {
            let mut token = TokenInfo::default();
            token.set(TokenAttributeIndex::Orth, (*orth).into());
            token.set(TokenAttributeIndex::Pos, (*pos).into());
            token
        })
        .collect()
}

pub(crate) const PUNCT_ANCHOR: &str = r#"
anchor: {name: "propositional_end", exclude: "TRAILING_APPARATUS"}
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment TRAILING_APPARATUS := [upos=PUNCT]+.

pattern toiu := [text=という].

policy
  admit @toiu terminal: {exact: true, anchor: propositional_end}.
end
"#;

pub(crate) const PUNCT_ANCHOR_TERMINAL: &str = "{exact: true, anchor: propositional_end}";

pub(crate) fn punct_anchor_matcher() -> CompiledCatalog {
    matcher_for(PUNCT_ANCHOR)
}

pub(crate) fn sym_anchor_matcher() -> CompiledCatalog {
    matcher_for(&PUNCT_ANCHOR.replace("pos=PUNCT", "pos=SYM"))
}

pub(crate) fn punct_anchor_with_terminal(value: &str) -> String {
    assert!(
        PUNCT_ANCHOR.contains(PUNCT_ANCHOR_TERMINAL),
        "PUNCT_ANCHOR must contain PUNCT_ANCHOR_TERMINAL"
    );
    PUNCT_ANCHOR.replace(PUNCT_ANCHOR_TERMINAL, value)
}

pub(crate) fn punct_anchor_with_distance(distance: Terminal) -> String {
    let spelling = match distance {
        Terminal::Exact => "exact: true".to_owned(),
        Terminal::Within(count) => format!("within: {count}"),
    };
    punct_anchor_with_terminal(&format!("{{{spelling}, anchor: propositional_end}}"))
}

/// Hand-built anchor positions stamped with [`PUNCT_ANCHOR`]'s structural anchor digest.
pub(crate) fn positions(entries: &[(&str, usize)]) -> AnchorPositions {
    AnchorPositions::new_for_test(
        *punct_anchor_matcher().anchor_digest(),
        entries
            .iter()
            .map(|(name, index)| (CompactString::new(*name), *index))
            .collect(),
    )
}

pub(crate) fn no_anchors() -> AnchorPositions {
    AnchorPositions::new_for_test(AnchorSetDigest::default(), BTreeMap::new())
}

pub(crate) fn verify_claims(source: &str) -> ClaimReport {
    verify_anchor_claims(&matcher_for(source), &tokenize_japanese)
}

pub(crate) fn unanchored_matcher() -> CompiledCatalog {
    matcher_for("pattern toiu := [text=という].\n")
}

pub(crate) use crate::support::full_match as record;

pub(crate) fn published_records(source: &str, words: &[&str]) -> Vec<Match> {
    matcher_for(source)
        .try_find_published_matches(&tokens_with_orth(words))
        .expect("the fixture declares no anchor, so nothing can fail to resolve")
}
