//! Tests for the sentence-local result-policy engine and derived sentence-anchor pre-pass.

use compact_str::CompactString;
use lingrep_core::fsm::{
    AnchorError, CatalogPolicy, CatalogPolicyParts, Match, PatternPolicy, PolicyStats, Terminal,
    apply_policy, strip_hidden,
};
use lingrep_core::testing::tokenize_japanese;
use lingrep_core::token_match::{TokenAttributeIndex, TokenInfoTrait};

use crate::policy_helpers::{
    PUNCT_ANCHOR, catalog_policy_for, matcher_for, no_anchors, positions, punct_anchor_matcher,
    punct_anchor_with_distance, record, sym_anchor_matcher, tokens_with_orth_and_pos,
    tokens_with_pos, unanchored_matcher,
};

struct Blank;

impl TokenInfoTrait for Blank {
    fn get(&self, _: TokenAttributeIndex) -> Option<&CompactString> {
        None
    }
}

fn sentence(length: usize) -> Vec<Blank> {
    (0..length).map(|_| Blank).collect()
}

fn policy(entries: &[(&str, PatternPolicy)]) -> CatalogPolicy {
    CatalogPolicy::from_parts(CatalogPolicyParts {
        entries: entries
            .iter()
            .map(|(name, entry)| (CompactString::new(*name), entry.clone()))
            .collect(),
        ..CatalogPolicyParts::default()
    })
}

fn hidden_only(fragment: &str) -> CatalogPolicy {
    CatalogPolicy::from_parts(CatalogPolicyParts {
        hidden: [(
            CompactString::new(format!("__policy__{fragment}")),
            CompactString::new(fragment),
        )]
        .into_iter()
        .collect(),
        ..CatalogPolicyParts::default()
    })
}

fn apply(
    catalog: &CatalogPolicy,
    matches: &[Match],
    sentence_len: usize,
) -> (Vec<Match>, PolicyStats) {
    let mut stats = PolicyStats::default();
    let published = apply_policy(
        catalog,
        matches,
        &sentence(sentence_len),
        &no_anchors(),
        &mut stats,
    )
    .expect("no fixture here names an anchor");
    (published, stats)
}

#[test]
fn output_name_relabels_the_published_record() {
    let catalog = policy(&[(
        "internal_name",
        PatternPolicy {
            output_name: Some(CompactString::new("よう")),
            ..PatternPolicy::default()
        },
    )]);
    let matches = [record("internal_name", 0, 2)];
    let (published, _) = apply(&catalog, &matches, 2);
    assert_eq!(published, vec![record("よう", 0, 2)]);
}

#[test]
fn synthesized_records_are_never_published() {
    let catalog = hidden_only("copula");
    let matches = [record("real", 0, 2), record("__policy__copula", 2, 4)];

    let (published, _) = apply(&catalog, &matches, 4);
    assert_eq!(published, vec![record("real", 0, 2)]);

    assert_eq!(strip_hidden(&catalog, &matches), vec![record("real", 0, 2)]);
}

#[test]
fn raw_mode_over_a_catalog_that_synthesizes_nothing_is_the_identity() {
    let catalog = policy(&[(
        "renamed",
        PatternPolicy {
            output_name: Some(CompactString::new("published")),
            ..PatternPolicy::default()
        },
    )]);
    let matches = [record("renamed", 0, 2), record("other", 2, 4)];
    assert_eq!(strip_hidden(&catalog, &matches), matches.to_vec());
}

#[test]
fn an_empty_policy_publishes_the_canonical_stream_unchanged() {
    let catalog = CatalogPolicy::default();
    let matches = [record("a", 0, 2), record("b", 1, 3)];
    let (published, stats) = apply(&catalog, &matches, 3);
    assert_eq!(published, matches.to_vec());
    assert_eq!(stats, PolicyStats::default());
}

#[test]
fn an_exact_terminal_admits_a_record_ending_at_the_anchor() {
    let matches = vec![record("toiu", 1, 3)];
    let mut stats = PolicyStats::default();

    let published = apply_policy(
        &catalog_policy_for(PUNCT_ANCHOR),
        &matches,
        &sentence(4),
        &positions(&[("propositional_end", 3)]),
        &mut stats,
    )
    .expect("the positions carry this catalog's digest");

    assert_eq!(published, matches, "the record ends at the anchor");
}

#[test]
fn anchor_positions_land_on_the_last_non_punctuation_token() {
    let matcher = punct_anchor_matcher();
    let tokens = tokens_with_pos(&["NOUN", "NOUN", "PUNCT"]);
    let positions = matcher.anchor_positions(&tokens);
    assert_eq!(
        positions
            .get("propositional_end", matcher.anchor_digest())
            .unwrap(),
        2
    );
}

#[test]
fn an_anchor_with_no_apparatus_falls_back_to_the_raw_end() {
    let matcher = punct_anchor_matcher();
    let tokens = tokens_with_pos(&["NOUN", "NOUN"]);
    let positions = matcher.anchor_positions(&tokens);
    assert_eq!(
        positions
            .get("propositional_end", matcher.anchor_digest())
            .unwrap(),
        2
    );
}

#[test]
fn an_all_punctuation_sentence_anchors_at_zero() {
    let matcher = punct_anchor_matcher();
    let tokens = tokens_with_pos(&["PUNCT", "PUNCT"]);
    let positions = matcher.anchor_positions(&tokens);
    assert_eq!(
        positions
            .get("propositional_end", matcher.anchor_digest())
            .unwrap(),
        0
    );
}

#[test]
fn positions_from_a_structurally_different_catalog_are_rejected() {
    let punct = punct_anchor_matcher();
    let other = sym_anchor_matcher();
    let tokens = tokens_with_pos(&["NOUN", "PUNCT"]);
    let positions = punct.anchor_positions(&tokens);
    assert_eq!(
        positions.get("propositional_end", other.anchor_digest()),
        Err(AnchorError::CatalogMismatch)
    );
}

#[test]
fn two_structurally_identical_catalogs_are_compatible() {
    let one = punct_anchor_matcher();
    let two = punct_anchor_matcher();
    let tokens = tokens_with_pos(&["NOUN", "PUNCT"]);
    assert_eq!(
        one.anchor_positions(&tokens)
            .get("propositional_end", two.anchor_digest()),
        Ok(1)
    );
}

#[test]
fn a_cloned_matcher_keeps_its_anchor_digest() {
    let matcher = punct_anchor_matcher();
    assert_eq!(matcher.clone().anchor_digest(), matcher.anchor_digest());
}

#[test]
fn an_absent_anchor_is_an_error_not_a_raw_end_fallback() {
    let matcher = punct_anchor_matcher();
    let tokens = tokens_with_pos(&["NOUN", "PUNCT"]);
    let positions = matcher.anchor_positions(&tokens);
    assert_eq!(
        positions.get("nowhere", matcher.anchor_digest()),
        Err(AnchorError::Unknown("nowhere".into()))
    );
}

#[test]
fn each_anchor_reports_the_position_of_its_own_exclude() {
    let catalog = r#"
anchor: [{name: "propositional_end", exclude: "TRAILING_PUNCT"}, {name: "two_back", exclude: "LAST_TWO"}]
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment TRAILING_PUNCT := [upos=PUNCT]+.

max_nesting: {depth: 0, witness: ["これは重要で|ある。"], divergence: ["これは重要である|（田中）。"]}
fragment LAST_TWO := [] [].

pattern one := [text=x].

pattern two := [text=y].

policy
  admit @one terminal: {exact: true, anchor: propositional_end}.
  admit @two terminal: {exact: true, anchor: two_back}.
end
"#;
    let matcher = matcher_for(catalog);
    let tokens = tokens_with_pos(&["NOUN", "NOUN", "NOUN", "PUNCT"]);
    let positions = matcher.anchor_positions(&tokens);

    assert_eq!(
        positions
            .get("propositional_end", matcher.anchor_digest())
            .unwrap(),
        3
    );
    assert_eq!(
        positions.get("two_back", matcher.anchor_digest()).unwrap(),
        2
    );
}

#[test]
fn an_anchor_free_catalog_yields_an_empty_but_compatible_position_set() {
    let matcher = unanchored_matcher();
    let tokens = tokens_with_pos(&["NOUN", "PUNCT"]);
    let positions = matcher.anchor_positions(&tokens);
    assert_eq!(
        positions.get("propositional_end", matcher.anchor_digest()),
        Err(AnchorError::Unknown("propositional_end".into()))
    );
}

#[test]
fn the_recorded_depth_two_transcript_is_reproduced() {
    let source =
        std::fs::read_to_string("../lingrep-core/tests/fixtures/catalogs/apparatus-depth2.lx")
            .expect("the committed depth-2 recognizer");
    let matcher = matcher_for(&source);
    for (sentence, expected) in [
        ("これは重要である（田中 2020）。", 5usize),
        ("これは重要である（田中 2020（改訂））。", 5),
        ("これは重要である（田中 2020（改訂（第2版）））。", 17),
    ] {
        let tokens = tokenize_japanese(sentence);
        let derived = matcher
            .anchor_positions(&tokens)
            .get("propositional_end", matcher.anchor_digest())
            .expect("the recognizer declares this anchor");
        assert_eq!(derived, expected, "{sentence}");
    }
}

#[test]
fn an_anchored_exact_terminal_admits_the_record_before_the_period() {
    let matcher = punct_anchor_matcher();
    let tokens = tokens_with_orth_and_pos(&[("研究", "NOUN"), ("という", "NOUN"), ("。", "PUNCT")]);
    let published = matcher
        .try_find_published_matches(&tokens)
        .expect("the catalog's own positions resolve");
    assert_eq!(published.len(), 1, "got {published:?}");
    assert_eq!((published[0].start, published[0].end), (1, 2));
}

#[test]
fn an_anchored_within_measures_from_the_anchor_not_the_raw_end() {
    let anchors = positions(&[("propositional_end", 3)]);

    let admitted = apply_policy(
        &catalog_policy_for(&punct_anchor_with_distance(Terminal::Within(1))),
        &[record("toiu", 0, 2)],
        &sentence(4),
        &anchors,
        &mut PolicyStats::default(),
    )
    .expect("the positions carry this catalog's digest");
    assert_eq!(
        admitted.len(),
        1,
        "one token short of the anchor is within 1"
    );

    let rejected = apply_policy(
        &catalog_policy_for(&punct_anchor_with_distance(Terminal::Within(0))),
        &[record("toiu", 0, 2)],
        &sentence(4),
        &anchors,
        &mut PolicyStats::default(),
    )
    .expect("the positions carry this catalog's digest");
    assert!(rejected.is_empty(), "Within(0) rejects one token short");
}

#[test]
fn a_record_reaching_past_the_anchor_is_rejected() {
    let anchors = positions(&[("propositional_end", 2)]);
    for distance in [Terminal::Exact, Terminal::Within(0), Terminal::Within(8)] {
        let published = apply_policy(
            &catalog_policy_for(&punct_anchor_with_distance(distance)),
            &[record("toiu", 0, 4)],
            &sentence(4),
            &anchors,
            &mut PolicyStats::default(),
        )
        .expect("the positions carry this catalog's digest");
        assert!(
            published.is_empty(),
            "{distance:?} must reject a record ending past the anchor"
        );
    }
}

#[test]
fn find_matches_is_unchanged_by_an_anchor_declaration() {
    let tokens = tokens_with_orth_and_pos(&[("研究", "NOUN"), ("という", "NOUN"), ("。", "PUNCT")]);
    assert_eq!(
        punct_anchor_matcher().find_matches(&tokens),
        unanchored_matcher().find_matches(&tokens)
    );
}

#[test]
fn each_definition_measures_against_the_anchor_it_names() {
    let catalog = r#"
anchor: [{name: "propositional_end", exclude: "TRAILING_PUNCT"}, {name: "two_back", exclude: "LAST_TWO"}]
max_nesting: {depth: 0, witness: ["これは重要である|。"], divergence: ["これは重要である|（田中）。"]}
fragment TRAILING_PUNCT := [upos=PUNCT]+.

max_nesting: {depth: 0, witness: ["これは重要で|ある。"], divergence: ["これは重要である|（田中）。"]}
fragment LAST_TWO := [] [].

pattern at_end := [text=x].
pattern two_short := [text=y].

policy
  admit @at_end terminal: {exact: true, anchor: propositional_end}.
  admit @two_short terminal: {exact: true, anchor: two_back}.
end
"#;
    let matcher = matcher_for(catalog);
    let tokens =
        tokens_with_orth_and_pos(&[("a", "NOUN"), ("y", "NOUN"), ("x", "NOUN"), ("。", "PUNCT")]);

    let published = matcher
        .try_find_published_matches(&tokens)
        .expect("the catalog's own positions resolve");

    assert_eq!(
        published,
        vec![record("two_short", 1, 2), record("at_end", 2, 3)],
        "each record is admitted by its own anchor and no other"
    );
}
