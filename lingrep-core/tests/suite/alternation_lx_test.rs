//! Publication-policy tests for `patterns/constructions/construction-alternations.lx`.
//!
//! Raw `examples:` claims run in `catalog_examples.rs`; these tests contrast
//! raw and published matches for the catalog's policy statements.

use lingrep_core::fsm::{CompileLimits, CompiledCatalog, Match, PatternSource, compile_catalog};
use lingrep_core::testing::tokenize_japanese;

fn matcher() -> CompiledCatalog {
    compile_catalog(
        PatternSource::named(
            "patterns/constructions/construction-alternations.lx",
            include_str!("../../../patterns/constructions/construction-alternations.lx"),
        ),
        CompileLimits::default(),
    )
    .expect("alternation lingrep patterns must compile strictly")
    .matcher
}

fn raw(matcher: &CompiledCatalog, sentence: &str) -> Vec<Match> {
    matcher.find_matches(&tokenize_japanese(sentence))
}

fn published(matcher: &CompiledCatalog, sentence: &str) -> Vec<Match> {
    matcher
        .try_find_published_matches(&tokenize_japanese(sentence))
        .expect("the catalog declares no anchor, so publication cannot fail on one")
}

fn names(records: &[Match]) -> Vec<&str> {
    records
        .iter()
        .map(|record| record.pattern.as_str())
        .collect()
}

#[test]
fn a_nested_light_verb_nominal_publishes_only_the_longest() {
    let matcher = matcher();
    let sentence = "研究発表をする。";

    let raw_records = raw(&matcher, sentence);
    let raw_light_verb = names(&raw_records)
        .into_iter()
        .filter(|name| *name == "lv_wo_suru")
        .count();
    assert_eq!(
        raw_light_verb, 2,
        "expected both raw lv_wo_suru nominals to match"
    );

    let records = published(&matcher, sentence);
    assert_eq!(names(&records), ["lv_wo_suru"]);
    let record = &records[0];
    assert_eq!(
        (record.start, record.end),
        (0, 4),
        "the published record must cover 研究発表をする whole"
    );
}

#[test]
fn overlapping_records_from_different_families_both_publish() {
    let matcher = matcher();
    let records = published(&matcher, "実験を行わなければならない。");
    let published_names = names(&records);

    assert!(
        published_names.contains(&"neg_nai"),
        "the negation observation is missing: {published_names:?}"
    );
    assert!(
        published_names.contains(&"cond_ba"),
        "the conditional observation was deleted by a cross-family contest: {published_names:?}"
    );

    let span = |name: &str| {
        records
            .iter()
            .find(|record| record.pattern == name)
            .map_or_else(
                || panic!("{name} must publish"),
                |record| (record.start, record.end),
            )
    };
    let (negation_start, negation_end) = span("neg_nai");
    let (conditional_start, conditional_end) = span("cond_ba");
    assert!(
        negation_start < conditional_end && conditional_start < negation_end,
        "the two records must overlap to test partitioning: \
         {negation_start}..{negation_end} and {conditional_start}..{conditional_end}"
    );
}

#[test]
fn a_quotative_to_matches_but_does_not_publish() {
    let matcher = matcher();
    let quotative = "彼はそういうことができると言った。";

    assert!(
        names(&raw(&matcher, quotative)).contains(&"cond_to"),
        "expected raw cond_to match on the quotative clause"
    );
    assert!(
        !names(&published(&matcher, quotative)).contains(&"cond_to"),
        "a quotative と published as a conditional: {:?}",
        names(&published(&matcher, quotative))
    );

    assert!(
        names(&published(&matcher, "研究を進めると分かる。")).contains(&"cond_to"),
        "an ordinary conditional と must still publish"
    );
}

#[test]
fn a_conditional_without_a_consequent_does_not_publish() {
    let matcher = matcher();
    let truncated = "実験を行うと";

    assert!(
        names(&raw(&matcher, truncated)).contains(&"cond_to"),
        "expected raw cond_to match on the truncated antecedent"
    );
    assert!(
        !names(&published(&matcher, truncated)).contains(&"cond_to"),
        "a conditional with no consequent published: {:?}",
        names(&published(&matcher, truncated))
    );
    assert!(
        names(&published(&matcher, "実験を行うと分かる。")).contains(&"cond_to"),
        "the same antecedent with a consequent must publish"
    );
}

#[test]
fn every_pattern_carries_its_family_and_its_key() {
    let matcher = matcher();
    let patterns = matcher.patterns();
    assert_eq!(patterns.len(), 9, "nine competing members");

    let policy = matcher.catalog_policy();
    let mut families: Vec<&str> = patterns
        .iter()
        .map(|(name, pattern)| {
            let family = pattern
                .metadata
                .get("alternation")
                .and_then(|value| value.as_str())
                .unwrap_or_else(|| panic!("{name} carries no alternation family"));
            assert!(
                policy
                    .get(name.as_str())
                    .is_some_and(|declared| !declared.key.is_empty()),
                "{name} would summarize by surface rather than by collexeme"
            );
            family
        })
        .collect();
    families.sort_unstable();
    families.dedup();
    assert_eq!(families, ["conditional", "light_verb", "negation"]);
}
