//! Structural tests for `patterns/constructions/collexemes.lx`.
//!
//! Raw `examples:` claims run in `catalog_examples.rs`; these tests check the
//! `れる`/`られる` partition and require a `key:` on every emitting pattern.

use std::collections::BTreeSet;

use lingrep_core::fsm::{CompileLimits, CompiledCatalog, PatternSource, compile_catalog};
use lingrep_core::testing::tokenize_japanese;
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo, TokenInfoTrait};

fn matcher() -> CompiledCatalog {
    compile_catalog(
        PatternSource::named(
            "patterns/constructions/collexemes.lx",
            include_str!("../../../patterns/constructions/collexemes.lx"),
        ),
        CompileLimits::default(),
    )
    .expect("collexeme lingrep patterns must compile strictly")
    .matcher
}

/// Probe sentences covering passive (with and without a `に` agent),
/// potential, honorific, and `する`-compound `れる`/`られる` uses.
const RARERU_SENTENCES: [&str; 7] = [
    "彼は先生に叱られた。",
    "私は雨に降られた。",
    "子供に泣かれて困った。",
    "この本はよく読まれている。",
    "ここから富士山が見られる。",
    "先生が話される。",
    "部屋を掃除される。",
];

fn rareru_sites(tokens: &[TokenInfo]) -> BTreeSet<usize> {
    let attribute = |index: usize, key: TokenAttributeIndex| {
        tokens
            .get(index)
            .and_then(|token| token.get(key))
            .map_or_default(compact_str::CompactString::as_str)
            .to_owned()
    };
    (0..tokens.len().saturating_sub(1))
        .filter(|&index| {
            attribute(index, TokenAttributeIndex::Pos1) == "動詞"
                && attribute(index, TokenAttributeIndex::CForm).starts_with("未然形")
                && attribute(index + 1, TokenAttributeIndex::Pos1) == "助動詞"
                && matches!(
                    attribute(index + 1, TokenAttributeIndex::Lemma).as_str(),
                    "れる" | "られる"
                )
        })
        .collect()
}

#[test]
fn the_two_rareru_patterns_partition_every_site() {
    let matcher = matcher();

    for sentence in RARERU_SENTENCES {
        let tokens = tokenize_japanese(sentence);
        let expected = rareru_sites(&tokens);
        assert!(
            !expected.is_empty(),
            "{sentence}: the probe carries no れる/られる site at all"
        );

        let starts = |pattern: &str| -> BTreeSet<usize> {
            matcher
                .find_matches(&tokens)
                .into_iter()
                .filter(|matched| matched.pattern == pattern)
                .map(|matched| matched.start)
                .collect()
        };
        let with_agent = starts("rareru_ni_agent");
        let without_agent = starts("rareru_no_agent");

        assert!(
            with_agent.is_disjoint(&without_agent),
            "{sentence}: a site is claimed by both patterns: {:?}",
            with_agent.intersection(&without_agent).collect::<Vec<_>>()
        );
        assert_eq!(
            with_agent
                .union(&without_agent)
                .copied()
                .collect::<BTreeSet<_>>(),
            expected,
            "{sentence}: the two patterns do not cover the れる/られる sites"
        );
    }
}

#[test]
fn every_collexeme_pattern_is_keyed() {
    let matcher = matcher();
    let patterns = matcher.patterns();
    assert_eq!(patterns.len(), 13, "thirteen emitting constructions");

    let policy = matcher.catalog_policy();
    let unkeyed: Vec<&str> = patterns
        .keys()
        .map(compact_str::CompactString::as_str)
        .filter(|name| {
            policy
                .get(name)
                .is_none_or(|pattern| pattern.key.is_empty())
        })
        .collect();
    assert!(
        unkeyed.is_empty(),
        "these patterns would summarize by surface rather than by collexeme: {unkeyed:?}"
    );
}
