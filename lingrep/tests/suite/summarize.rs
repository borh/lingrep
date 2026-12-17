// Exempt test/bench/example code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(
    clippy::string_slice,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::todo,
    clippy::unimplemented,
    clippy::unreachable,
    clippy::exit,
    clippy::unchecked_time_subtraction,
    clippy::unwrap_used
)]

use lingrep_core::testing::execution::execute_fixture;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use lingrep::direct_source::matched_surface;
use lingrep::protocol::query::{MetadataValueData, PatternCount, SectionData};
use lingrep::protocol::validate_query_jsonl;
use lingrep::summary::{
    AggregationGroup, AggregationInput, MetadataValueTally, SectionTally, SpillLayout,
    SummaryAggregator, SummaryPartition, SummaryRow,
};
use lingrep_core::analysis::{InputUnitId, NormalizationPolicy, TextUnit};
use lingrep_core::corpus::DocumentId;
use lingrep_core::execution::{
    CancellationFlag, ExecutionBatch, ExecutionError, ExecutionLimits, ExecutionSentence,
    MatchSink, RunOutcome, SentenceAdmission, SentenceBatchSource, SentenceLocation, SinkControl,
    TokenizedBatchObservation,
};
use lingrep_core::fsm::{
    CompileLimits, CompiledCatalog, Match, PatternSource, ProjectedKeyField, compile_catalog,
};
use lingrep_core::spill::TempBudget;
use lingrep_core::testing::MiniDictionary;
use lingrep_core::token_match::{TokenInfo, TokenSequence};
use lingrep_corpus::CorpusArtifact;
use roaring::RoaringTreemap;
use serde_json::Value;
use tempfile::TempDir;

use crate::support::{
    assert_success, build_single_sentence_artifact, full_sentence_source, lingrep, lingrep_std,
    lingrep_without_dictionary, missing_attribute_location, parse_jsonl,
};

fn row(pattern_ordinal: u64, rank: u64, surface: &'static str, count: u64) -> SummaryRow {
    SummaryRow {
        partition: SummaryPartition::pattern(pattern_ordinal),
        rank,
        group: AggregationGroup::Surface(surface.to_owned()),
        count,
    }
}

fn summarize_fixture(
    input: &[(u64, &str)],
    resident_key_limit: usize,
    max_temp_bytes: u64,
    top: Option<u64>,
) -> std::io::Result<Vec<SummaryRow>> {
    let mut summary = SummaryAggregator::with_limits(resident_key_limit, 2, max_temp_bytes, 2)?;
    for &(pattern_ordinal, surface) in input {
        summary.add(
            SummaryPartition::pattern(pattern_ordinal),
            AggregationInput::Surface(surface.to_owned()),
        )?;
    }
    let mut finalized = summary.finalize()?;
    let mut rows = Vec::new();
    finalized.visit(top, |actual| {
        rows.push(actual.clone());
        Ok::<(), std::convert::Infallible>(())
    })?;
    Ok(rows)
}

/// Tests author the published shape; the aggregator takes the borrowed one.
fn aggregation_input(group: &AggregationGroup) -> AggregationInput<'_> {
    match group {
        AggregationGroup::Surface(value) => AggregationInput::Surface(value.clone()),
        AggregationGroup::Unit(value) => AggregationInput::Unit(value),
        AggregationGroup::Term(value) => AggregationInput::Term(value),
        AggregationGroup::Key(fields) => AggregationInput::Key(fields),
        AggregationGroup::LexicalKey(fields) => AggregationInput::LexicalKey(fields),
    }
}

fn finalize_groups(groups: &[AggregationGroup]) -> Vec<SummaryRow> {
    let mut summary = SummaryAggregator::with_limits(1, 2, u64::MAX, 2).unwrap();
    for group in groups {
        summary
            .add(SummaryPartition::pattern(0), aggregation_input(group))
            .unwrap();
    }
    let mut finalized = summary.finalize().unwrap();
    let mut rows = Vec::new();
    finalized
        .visit(None, |row| {
            rows.push(row.clone());
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap();
    rows
}

fn projected_group(names: &[&str]) -> AggregationGroup {
    AggregationGroup::Key(
        names
            .iter()
            .map(|name| ProjectedKeyField {
                name: (*name).into(),
                value: "same".into(),
            })
            .collect(),
    )
}

#[test]
fn spill_merge_matches_an_independent_oracle_and_orders_utf8_bytes() {
    let input = [
        (1, "猫"),
        (0, "犬"),
        (0, "猫"),
        (0, "犬"),
        (1, "α"),
        (1, "猫"),
        (1, "あ"),
    ];

    let actual = summarize_fixture(&input, 2, u64::MAX, None).unwrap();

    assert_eq!(
        actual,
        [
            row(0, 1, "犬", 2),
            row(0, 2, "猫", 1),
            row(1, 1, "猫", 2),
            row(1, 2, "α", 1),
            row(1, 3, "あ", 1),
        ]
    );
}

#[test]
fn top_is_applied_per_authored_pattern_after_exact_counting() {
    let input = [
        (1, "猫"),
        (0, "犬"),
        (0, "猫"),
        (0, "犬"),
        (1, "α"),
        (1, "猫"),
        (1, "あ"),
    ];

    let actual = summarize_fixture(&input, 1, u64::MAX, Some(1)).unwrap();

    assert_eq!(actual, [row(0, 1, "犬", 2), row(1, 1, "猫", 2)]);
}

#[test]
fn equal_count_key_schema_order_is_independent_of_encounter_order() {
    let authored = projected_group(&["pos1", "pos2"]);
    let reversed = projected_group(&["pos2", "pos1"]);
    let expected = vec![authored.clone(), reversed.clone()];

    for groups in [
        vec![authored.clone(), reversed.clone()],
        vec![reversed, authored],
    ] {
        let rows = finalize_groups(&groups);
        assert_eq!(
            rows.iter().map(|row| row.group.clone()).collect::<Vec<_>>(),
            expected
        );
        assert!(rows.iter().all(|row| row.count == 1));
    }
}

#[test]
fn equal_count_group_kinds_have_a_canonical_order() {
    let expected = vec![
        AggregationGroup::Surface("surface".into()),
        AggregationGroup::Unit("unit".into()),
        projected_group(&["pos1"]),
    ];

    for groups in [expected.clone(), expected.iter().cloned().rev().collect()] {
        let rows = finalize_groups(&groups);
        assert_eq!(
            rows.iter().map(|row| row.group.clone()).collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn shipped_pos_distributions_publish_exact_typed_groups_and_equal_isolation() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.txt");
    fs::write(&corpus, "猫。犬。猫。\n").unwrap();
    let catalog =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../patterns/lexicon/pos-distributions.lx");

    let run = |patterns: Option<&std::path::Path>, inline: Option<&str>| {
        let mut command = lingrep();
        command.arg("--json").arg("summarize");
        if let Some(patterns) = patterns {
            command.arg("--patterns").arg(patterns);
        }
        if let Some(inline) = inline {
            command.arg("--pattern").arg(inline);
        }
        let output = command
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg(&corpus)
            .output()
            .unwrap();
        assert_success(&output);
        summary_events(&parse_jsonl(&output.stdout))
            .into_iter()
            .map(|event| event["data"].clone())
            .collect::<Vec<_>>()
    };

    let combined = run(Some(&catalog), None);
    assert_eq!(combined.len(), 4);
    let noun = combined
        .iter()
        .find(|row| {
            row["pattern"] == "unidic_pos_distribution"
                && row["group"]["fields"][0]["value"] == "名詞"
        })
        .unwrap();
    assert_eq!(noun["count"], 3);
    assert_eq!(noun["group"]["kind"], "key");
    assert_eq!(
        noun["group"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field["value"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["名詞", "普通名詞", "一般", "*"]
    );

    let mut isolated = run(None, Some("key: [upos]\npattern pos_distribution := []."));
    isolated.extend(run(
        None,
        Some("key: [unidic.pos1, unidic.pos2, unidic.pos3, unidic.pos4]\npattern unidic_pos_distribution := []."),
    ));
    let canonical = |mut rows: Vec<Value>| {
        rows.sort_by_key(|row| serde_json::to_string(row).unwrap());
        rows
    };
    assert_eq!(canonical(combined), canonical(isolated));
}

#[test]
fn shipped_ngram_catalog_counts_overlapping_windows_without_crossing_sentences() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("ngrams.txt");
    fs::write(&corpus, "猫と犬と猫\n猫と犬と猫\n").unwrap();
    let catalog = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../patterns/lexicon/ngrams.lx");

    let output = lingrep()
        .args(["--json", "summarize", "--patterns"])
        .arg(catalog)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg(corpus)
        .output()
        .unwrap();
    assert_success(&output);

    let events = parse_jsonl(&output.stdout);
    let mut actual = summary_events(&events)
        .into_iter()
        .map(|event| {
            let data = &event["data"];
            let values = data["group"]["fields"]
                .as_array()
                .unwrap()
                .iter()
                .map(|field| field["value"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            (
                data["pattern"].as_str().unwrap().to_owned(),
                values,
                data["count"].as_u64().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    actual.sort();

    let keyed = |tokens: &[&str]| {
        tokens
            .iter()
            .flat_map(|token| {
                [
                    (*token).to_owned(),
                    if *token == "と" { "ADP" } else { "NOUN" }.to_owned(),
                ]
            })
            .collect::<Vec<_>>()
    };
    let mut expected = vec![
        ("unigram".to_owned(), keyed(&["猫"]), 4),
        ("unigram".to_owned(), keyed(&["と"]), 4),
        ("unigram".to_owned(), keyed(&["犬"]), 2),
        ("bigram".to_owned(), keyed(&["猫", "と"]), 2),
        ("bigram".to_owned(), keyed(&["と", "犬"]), 2),
        ("bigram".to_owned(), keyed(&["犬", "と"]), 2),
        ("bigram".to_owned(), keyed(&["と", "猫"]), 2),
        ("trigram".to_owned(), keyed(&["猫", "と", "犬"]), 2),
        ("trigram".to_owned(), keyed(&["と", "犬", "と"]), 2),
        ("trigram".to_owned(), keyed(&["犬", "と", "猫"]), 2),
        ("fourgram".to_owned(), keyed(&["猫", "と", "犬", "と"]), 2),
        ("fourgram".to_owned(), keyed(&["と", "犬", "と", "猫"]), 2),
        (
            "fivegram".to_owned(),
            keyed(&["猫", "と", "犬", "と", "猫"]),
            2,
        ),
    ];
    expected.sort();
    assert_eq!(actual, expected, "events={events:#?}");
}

#[test]
fn token_window_counts_equal_the_matcher_rows_ranks_and_unkeyed_count() {
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("windows.conllu");
    let sentence = |tokens: &[(&str, &str)]| {
        let mut rows = String::new();
        for (index, (form, lemma)) in tokens.iter().enumerate() {
            rows.push_str(&format!(
                "{}\t{form}\t{lemma}\tX\t_\t_\t0\troot\t_\t_\n",
                index + 1
            ));
        }
        rows.push('\n');
        rows
    };
    fs::write(
        &corpus,
        [
            sentence(&[("b", "b"), ("a", "a"), ("b", "b"), ("a", "a"), ("c", "c")]),
            sentence(&[("a", "a")]),
            sentence(&[("c", "c"), ("a", "_"), ("b", "b")]),
            sentence(&[("ab", "ab"), ("a", "a"), ("b", "b"), ("a", "b")]),
        ]
        .concat(),
    )
    .unwrap();
    let patterns = directory.path().join("windows.lx");
    fs::write(
        &patterns,
        "key: [text, lemma]\npattern one := [].\n\n\
         key: [$a.text, $a.lemma, $b.text, $b.lemma]\npattern two := (?<a> []) (?<b> []).\n\n\
         key: [$a.text, $a.lemma, $b.text, $b.lemma, $c.text, $c.lemma]\n\
         pattern three := (?<a> []) (?<b> []) (?<c> []).\n",
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let output = lingrep()
            .args([
                "--json",
                "summarize",
                "--input-format",
                "conllu",
                "--patterns",
            ])
            .arg(&patterns)
            .args(extra)
            .arg(&corpus)
            .output()
            .unwrap();
        assert_success(&output);
        let events = parse_jsonl(&output.stdout);
        let rows = summary_events(&events)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        (rows, event(&events, "complete")["data"]["counters"].clone())
    };

    for top in [&[][..], &["--top", "2"][..], &["--top", "500000"][..]] {
        let (rows, counters) = run(top);
        let (matched_rows, matched_counters) = run(&[top, &["--trace-policy", "1"]].concat());
        assert!(!rows.is_empty());
        assert_eq!(rows, matched_rows, "top={top:?}");
        assert_eq!(counters, matched_counters, "top={top:?}");
        let (covered_rows, covered_counters) = run(&[top, &["--grouping-coverage"]].concat());
        assert_eq!(rows, covered_rows, "top={top:?}");
        assert_eq!(counters, covered_counters, "top={top:?}");
        assert_eq!(
            counters["records_unkeyed"], 4,
            "windows over the token without a lemma"
        );
    }
}

#[test]
fn cross_variant_groups_merge_into_one_row_across_shards() {
    use lingrep_core::fsm::{LexicalProjectedKeyField, LexicalProjectedKeyValue};
    // An ordinary key and an all-scalar lexical key with the same field names
    // and values are one group. Equality, the routing hash, and shard-local
    // interning must all agree on that, or the count splits.
    let ordinary = AggregationGroup::Key(vec![ProjectedKeyField {
        name: "surface".into(),
        value: "犬".into(),
    }]);
    let lexical = AggregationGroup::LexicalKey(vec![LexicalProjectedKeyField {
        name: "surface".into(),
        value: LexicalProjectedKeyValue::Scalar("犬".into()),
    }]);
    for shards in [1, 2, 3] {
        // Engagement at one key forces the sharded path immediately.
        let mut summary = SummaryAggregator::with_limits(1, 2, u64::MAX, shards).unwrap();
        for group in [&ordinary, &lexical, &ordinary, &lexical, &lexical] {
            summary
                .add(SummaryPartition::pattern(7), aggregation_input(group))
                .unwrap();
        }
        let mut finalized = summary.finalize().unwrap();
        let mut rows = Vec::new();
        finalized
            .visit(None, |row| {
                rows.push((row.partition.pattern_ordinal, row.count));
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap();
        assert_eq!(rows, [(7, 5)], "shards={shards}");
    }
}

#[test]
fn a_spill_layout_counts_each_shard_at_fan_in_plus_two_and_each_tally_at_fan_in_plus_one() {
    assert_eq!(SpillLayout::new(8).files_open_at_once(0), 8 * 18);
    assert_eq!(SpillLayout::new(8).files_open_at_once(3), 8 * 18 + 3 * 17);
    assert_eq!(SpillLayout::MINIMUM.files_open_at_once(0), 4);
    assert_eq!(SpillLayout::MINIMUM.files_open_at_once(1), 4 + 3);
}

#[test]
fn a_spill_layout_fits_fewer_shards_then_a_narrower_merge() {
    let layout = |shards, merge_fan_in| SpillLayout {
        shards,
        merge_fan_in,
    };
    for (requested, tallies, available, expected) in [
        (8, 0, 10_000, Some(layout(8, 16))),
        (8, 0, 144, Some(layout(8, 16))),
        (8, 0, 143, Some(layout(7, 16))),
        (8, 0, 36, Some(layout(2, 16))),
        (8, 0, 35, Some(layout(1, 16))),
        (8, 0, 18, Some(layout(1, 16))),
        (8, 0, 17, Some(layout(1, 15))),
        (8, 0, 6, Some(layout(1, 4))),
        (8, 0, 4, Some(layout(1, 2))),
        (8, 0, 3, None),
        (2, 0, 10_000, Some(layout(2, 16))),
        (1, 1, 35, Some(layout(1, 16))),
        (1, 1, 34, Some(layout(1, 15))),
        (1, 1, 7, Some(layout(1, 2))),
        (1, 1, 6, None),
    ] {
        assert_eq!(
            SpillLayout::new(requested).fit(tallies, available),
            expected,
            "requested={requested} tallies={tallies} available={available}"
        );
    }
}

#[test]
fn shard_count_does_not_change_published_rows() {
    // Compare frozen and unfrozen vocabularies against one resident shard.
    let groups = [
        AggregationGroup::Surface("ん".into()),
        AggregationGroup::Surface("あ".into()),
        AggregationGroup::Unit("あ ん".into()),
        AggregationGroup::Surface("あ".into()),
        projected_group(&["a", "b"]),
        projected_group(&["a"]),
        AggregationGroup::Surface("ん".into()),
        projected_group(&["a", "b"]),
    ];
    let rows_with = |shards: usize, limit| {
        let mut summary = SummaryAggregator::with_limits(limit, 2, u64::MAX, shards).unwrap();
        for (ordinal, group) in groups.iter().enumerate() {
            summary
                .add(
                    SummaryPartition::pattern((ordinal % 3) as u64),
                    aggregation_input(group),
                )
                .unwrap();
        }
        let mut finalized = summary.finalize().unwrap();
        let mut rows = Vec::new();
        finalized
            .visit(None, |row| {
                rows.push(row.clone());
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap();
        rows
    };
    let single = rows_with(1, 32);
    for limit in [1, 3, 8, 32] {
        for shards in [1, 2, 5] {
            assert_eq!(
                single,
                rows_with(shards, limit),
                "shards={shards}, limit={limit}"
            );
        }
    }
}

#[test]
fn temp_exhaustion_is_exact_and_publishes_no_rows() {
    let mut summary = SummaryAggregator::with_limits(1, 2, 1, 2).unwrap();
    let mut published = Vec::<SummaryRow>::new();

    let result: std::io::Result<u64> = (|| {
        for surface in ["一", "二", "三", "四"] {
            summary.add(
                SummaryPartition::pattern(0),
                AggregationInput::Surface(surface.to_owned()),
            )?;
        }
        let mut finalized = summary.finalize()?;
        Ok(finalized.visit(None, |row| {
            published.push(row.clone());
            Ok::<(), std::convert::Infallible>(())
        })?)
    })();

    assert!(result.is_err());
    assert!(published.is_empty());
}

#[test]
fn direct_filesystem_and_prepared_summaries_have_identical_semantics_and_identity() {
    let fixture = QueryFixture::new();
    let direct = fixture.direct_jsonl();
    let prepared = fixture.prepared_jsonl();
    assert_success(&direct);
    assert_success(&prepared);
    validate_query_jsonl(&direct.stdout).unwrap();
    validate_query_jsonl(&prepared.stdout).unwrap();

    let direct_events = parse_jsonl(&direct.stdout);
    let prepared_events = parse_jsonl(&prepared.stdout);
    assert_eq!(
        semantic_summary_events(&direct_events),
        semantic_summary_events(&prepared_events)
    );

    let direct_run = event(&direct_events, "run");
    let prepared_run = event(&prepared_events, "run");
    let direct_complete = event(&direct_events, "complete");
    let prepared_complete = event(&prepared_events, "complete");
    assert_eq!(direct_run["data"]["mode"], "summarize");
    assert_eq!(prepared_run["data"]["mode"], "summarize");
    assert_eq!(direct_run["data"]["inventory"], Value::Null);
    assert_eq!(
        prepared_run["data"]["inventory"],
        prepared_complete["data"]["inventory"]
    );
    for field in [
        "catalog_fingerprint",
        "definition_count",
        "dictionary_identity",
        "reader_identity",
        "token_schema_identity",
        "ordering",
        "span_convention",
        "execution_limits",
        "temporary_storage_limits",
        "traversal_limits",
    ] {
        assert_eq!(
            direct_run["data"][field], prepared_run["data"][field],
            "{field}"
        );
    }
    for field in ["source_identity", "analysis_identity", "inventory"] {
        assert_eq!(
            direct_complete["data"][field], prepared_complete["data"][field],
            "{field}"
        );
    }
    assert_eq!(direct_complete["data"]["coverage"], "full");
    assert_eq!(prepared_complete["data"]["coverage"], "full");
    assert_eq!(direct_complete["data"]["termination"], "eof");
    assert_eq!(prepared_complete["data"]["termination"], "eof");
    assert_eq!(direct_complete["data"]["inventory"]["documents"], 4);
    assert_eq!(direct_complete["data"]["inventory"]["distinct_targets"], 3);
    assert_eq!(direct_complete["data"]["inventory"]["alias_documents"], 1);
    assert_eq!(direct_complete["data"]["inventory"]["external_targets"], 1);
}

/// A JSONL source file carries many documents, while discovery counts source
/// files. `summarize` compared the admitted-document count against the
/// discovered-file count and so rejected every JSONL input holding more than
/// one document — `matches` accepted the same input, because it compares
/// quantities in the same unit.
///
/// Every other fixture here writes one document per file, which makes the two
/// counts coincide and hides the confusion. This one does not.
#[test]
fn a_jsonl_file_holding_several_documents_is_summarized() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"猫。\"]}\n{\"sentences\":[\"犬。\"]}\n{\"sentences\":[\"猫。\"]}\n",
    )
    .unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern animal := [text in {猫, 犬}].\n").unwrap();

    let output = lingrep()
        .arg("--json")
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    let events = parse_jsonl(&output.stdout);
    let complete = event(&events, "complete");
    assert_eq!(complete["data"]["counters"]["documents_admitted"], 3);
    assert_eq!(complete["data"]["inventory"]["documents"], 1);
    assert_eq!(complete["data"]["coverage"], "full");

    let tsv = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_success(&tsv);
    assert_eq!(
        String::from_utf8(tsv.stdout).unwrap(),
        "animal\t1\t猫\t2\nanimal\t2\t犬\t1\n"
    );
}

#[test]
fn top_one_publishes_one_row_for_each_pattern_and_keeps_exact_counts() {
    let dictionary = MiniDictionary::new();
    let fixture = QueryFixture::new();
    let output = lingrep()
        .arg("--json")
        .args(["summarize", "--patterns"])
        .arg(&fixture.patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--top", "1"])
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert_success(&output);
    validate_query_jsonl(&output.stdout).unwrap();

    let events = parse_jsonl(&output.stdout);
    let summaries = summary_events(&events);
    assert_eq!(summaries.len(), 2);
    assert_eq!(summaries[0]["data"]["pattern"], "z_animal");
    assert_eq!(summaries[0]["data"]["rank"], 1);
    assert_eq!(summaries[0]["data"]["group"]["kind"], "surface");
    assert_eq!(summaries[0]["data"]["group"]["value"], "犬");
    assert_eq!(summaries[0]["data"]["count"], 4);
    assert_eq!(summaries[1]["data"]["pattern"], "a_punctuation");
    assert_eq!(summaries[1]["data"]["rank"], 1);
    assert_eq!(summaries[1]["data"]["group"]["kind"], "surface");
    assert_eq!(summaries[1]["data"]["group"]["value"], "。");
    assert_eq!(summaries[1]["data"]["count"], 7);
    assert_eq!(event(&events, "run")["data"]["requested_top"], 1);
    assert_eq!(
        event(&events, "complete")["data"]["counters"]["matches_found"],
        14
    );
    assert_eq!(
        event(&events, "complete")["data"]["counters"]["records_emitted"],
        2
    );
    let complete = event(&events, "complete");
    assert_eq!(complete["data"]["resources"]["temporary_storage_bytes"], 0);
    assert!(
        complete["data"]["resources"]["temporary_storage_bytes"]
            .as_u64()
            .unwrap()
            <= complete["data"]["resources"]["temporary_storage_limits"]["max_temp_bytes"]
                .as_u64()
                .unwrap()
    );
}

#[test]
fn stdin_summary_uses_stream_identity_and_exact_counts() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern any := [].\n").unwrap();
    let output = lingrep()
        .arg("--json")
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg("-")
        .write_stdin("猫。\n犬。\n猫。\n")
        .output()
        .unwrap();
    assert_success(&output);

    let events = parse_jsonl(&output.stdout);
    assert_eq!(event(&events, "run")["data"]["corpus_kind"], "stdin");
    assert_eq!(event(&events, "complete")["data"]["corpus_kind"], "stdin");
    assert!(
        event(&events, "complete")["data"]["observed_content_digest"]
            .as_str()
            .is_some()
    );
    let actual = summary_events(&events)
        .into_iter()
        .map(|record| {
            (
                record["data"]["group"]["value"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
                record["data"]["count"].as_u64().unwrap(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        actual,
        BTreeMap::from([
            ("。".to_owned(), 3),
            ("犬".to_owned(), 1),
            ("猫".to_owned(), 2)
        ])
    );
}

#[test]
fn temp_exhaustion_after_run_publishes_no_summary_or_complete() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern any := [].\n").unwrap();
    let output = lingrep()
        .args(["--json", "summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", "1")
        .args(["--max-temp-bytes", "1"])
        .arg("-")
        .write_stdin("猫。\n犬。\n")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let events = parse_jsonl(&output.stdout);
    assert_eq!(
        events
            .iter()
            .map(|record| record["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["run", "definition"]
    );
    let diagnostics = parse_jsonl(&output.stderr);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["data"]["stage"], "aggregation");
    assert_eq!(diagnostics[0]["data"]["code"], "temp_budget_exceeded");
}

#[test]
fn prepared_summary_rejects_a_token_without_surface_or_text() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let artifact = directory.path().join("missing-orth.lingcorpus");
    let missing = TokenInfo::default().with_lemma("fallback-must-not-appear");
    runtime.block_on(build_single_sentence_artifact(
        &artifact,
        "surface",
        std::slice::from_ref(&missing),
    ));
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern any := [].\n").unwrap();
    let output = lingrep_without_dictionary()
        .args(["--json", "summarize", "--patterns"])
        .arg(&patterns)
        .args(["--corpus"])
        .arg(&artifact)
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        parse_jsonl(&output.stdout)
            .iter()
            .map(|record| record["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["run", "definition"]
    );
    let diagnostic = parse_jsonl(&output.stderr);
    assert_eq!(diagnostic[0]["data"]["code"], "missing_required_attribute");
    assert_eq!(
        diagnostic[0]["data"]["location"],
        serde_json::json!({
            "source_name": "a.md",
            "source_span": null,
            "corpus_sentence_ordinal": 0,
            "token_index": 0
        })
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("fallback-must-not-appear"));

    let location = SentenceLocation {
        lookaround_divisions: None,
        source_metadata: None,
        corpus_sentence_ordinal: 0,
        document_id: DocumentId::new(0),
        document_ordinal: 0,
        document_sentence_ordinal: 0,
        source_name: "a.md".into(),
    };
    let matcher = compile_matcher("pattern any := [].\n");
    let direct_error = execute_surface(
        OneBatchSource(Some(ExecutionBatch::Text(vec![ExecutionSentence {
            value: TextUnit::sentence(
                InputUnitId::new(location.corpus_sentence_ordinal),
                "raw",
                NormalizationPolicy::None,
            )
            .unwrap(),
            location,
        }]))),
        move |_| vec![missing.clone()],
        &matcher,
    )
    .unwrap_err();
    let prepared_error = execute_surface(
        full_sentence_source(&CorpusArtifact::open(&artifact).unwrap()),
        |_| panic!("prepared execution must not tokenize raw text"),
        &matcher,
    )
    .unwrap_err();
    assert_eq!(
        missing_attribute_location(&direct_error),
        missing_attribute_location(&prepared_error)
    );
    assert_eq!(
        diagnostic[0]["data"]["location"]["source_name"],
        missing_attribute_location(&direct_error).0
    );
    assert_eq!(
        diagnostic[0]["data"]["location"]["corpus_sentence_ordinal"],
        missing_attribute_location(&direct_error).1
    );
    assert_eq!(
        diagnostic[0]["data"]["location"]["token_index"],
        missing_attribute_location(&direct_error).2
    );
}

#[test]
fn alias_warning_precedes_tsv_rows_and_documents_multiplicity_semantics() {
    let dictionary = MiniDictionary::new();
    let fixture = QueryFixture::new();
    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&fixture.patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg("--tsv")
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert_success(&output);

    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "z_animal\t1\t犬\t4\nz_animal\t2\t猫\t3\na_punctuation\t1\t。\t7\n"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("warning[aliased_source_documents]"));
    assert!(stderr.contains("alias_documents=1"));
    assert!(stderr.contains("max_target_multiplicity=2"));

    let help = lingrep()
        .args(["summarize", "--help-all"])
        .output()
        .unwrap();
    assert_success(&help);
    assert!(
        String::from_utf8(help.stdout)
            .unwrap()
            .contains("each alias contributes its own counts")
    );

    let json_warning = lingrep()
        .args(["--json", "summarize", "--patterns"])
        .arg(&fixture.patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg(&fixture.root)
        .output()
        .unwrap();
    assert_success(&json_warning);
    let diagnostics = parse_jsonl(&json_warning.stderr);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["data"]["code"], "aliased_source_documents");
    assert_eq!(diagnostics[0]["data"]["severity"], "warning");
    assert_eq!(diagnostics[0]["data"]["stage"], "aggregation");
}

#[cfg(unix)]
#[test]
fn cancellation_before_finalize_publishes_no_summary_or_complete() {
    let dictionary = MiniDictionary::new();
    use std::io::{BufRead, BufReader, ErrorKind, Write};
    use std::process::Stdio;

    let directory = tempfile::tempdir().unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern any := [].\n").unwrap();
    let mut child = lingrep_std()
        .args(["--json", "summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut prefix = String::new();
    stdout.read_line(&mut prefix).unwrap();
    stdout.read_line(&mut prefix).unwrap();
    crate::support::signal_child(&child, libc::SIGINT).unwrap();
    // Immediate EOF can let the empty run finish before the signal thread observes SIGINT.
    let mut input = child.stdin.take().unwrap();
    if let Err(error) = input.write_all("猫。\n".repeat(100_000).as_bytes()) {
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    }
    drop(input);
    let status = child.wait().unwrap();
    stdout.read_to_string(&mut prefix).unwrap();

    assert_eq!(status.code(), Some(130));
    let events = parse_jsonl(prefix.as_bytes());
    assert_eq!(
        events
            .iter()
            .map(|record| record["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["run", "definition"]
    );
}

#[test]
fn by_document_publishes_every_document_with_an_admitted_sentence() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("documents.jsonl");
    fs::write(
        &input,
        "{\"text\":\"猫。猫。\",\"metadata\":{\"id\":\"first\"}}\n\
         {\"text\":\"犬。\",\"metadata\":{\"id\":\"second\"}}\n\
         {\"text\":\"\",\"metadata\":{\"id\":\"empty\"}}\n\
         {\"text\":\"猫。犬。\",\"metadata\":{\"id\":\"third\"}}\n",
    )
    .unwrap();
    let artifact = directory.path().join("documents.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert_success(&built);

    let mut published = Vec::new();
    for prepared in [false, true] {
        let mut command = lingrep();
        command.args([
            "--json",
            "summarize",
            "--pattern",
            "cat := [text=猫].",
            "--by-document",
            "--source-metadata",
            "@document.id",
        ]);
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command
                .arg("--dict-path")
                .arg(dictionary.path())
                .arg(&input);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        validate_query_jsonl(&output.stdout).unwrap();
        let events = parse_jsonl(&output.stdout);
        let documents = events
            .iter()
            .filter(|record| record["type"] == "document")
            .map(|record| {
                let data = &record["data"];
                (
                    data["document"].as_u64().unwrap(),
                    data["sentences_admitted"].as_u64().unwrap(),
                    data["tokens_admitted"].as_u64().unwrap(),
                    data["source_metadata"]["document"]["id"].clone(),
                )
            })
            .collect::<Vec<_>>();
        let ids = documents
            .iter()
            .map(|document| document.3.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["first", "second", "third"], "prepared={prepared}");
        assert_eq!(
            documents.iter().map(|document| document.1).sum::<u64>(),
            5,
            "prepared={prepared}"
        );
        let rows = summary_events(&events)
            .into_iter()
            .map(|record| {
                (
                    record["data"]["document"].as_u64().unwrap(),
                    record["data"]["count"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [(documents[0].0, 2), (documents[2].0, 1)],
            "prepared={prepared}"
        );
        assert_eq!(
            event(&events, "complete")["data"]["counters"]["documents_admitted"],
            3,
            "prepared={prepared}"
        );
        published.push((documents, rows));
    }
    assert_eq!(published[0], published[1]);
}

#[test]
fn by_document_tallies_spill_with_metadata_and_respect_the_temporary_budget() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("documents.jsonl");
    let label = format!("{}\n引用\"", "x".repeat(1024));
    let documents = (0..384)
        .map(|ordinal| {
            serde_json::json!({
                "sentences": ["猫", "犬"],
                "metadata": {"ordinal": ordinal, "label": label},
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&input, documents).unwrap();
    let run = |budget| {
        lingrep()
            .args([
                "--json",
                "summarize",
                "--by-document",
                "--input-format",
                "jsonl",
                "--source-metadata",
                "@document.ordinal",
                "--source-metadata",
                "@document.label",
                "--pattern",
                "absent := [text=never].",
                "--max-temp-bytes",
                budget,
                "--dict-path",
            ])
            .arg(dictionary.path())
            .arg(&input)
            .output()
            .unwrap()
    };

    let output = run("4194304");
    assert_success(&output);
    validate_query_jsonl(&output.stdout).unwrap();
    let events = parse_jsonl(&output.stdout);
    let peak = event(&events, "complete")["data"]["resources"]["temporary_storage_bytes"]
        .as_u64()
        .unwrap();
    assert!((262_144..=4_194_304).contains(&peak));
    let documents = events
        .iter()
        .filter(|event| event["type"] == "document")
        .collect::<Vec<_>>();
    assert_eq!(documents.len(), 384);
    for (ordinal, event) in documents.into_iter().enumerate() {
        let data = &event["data"];
        assert_eq!(data["document"], ordinal);
        assert_eq!(data["sentences_admitted"], 2);
        assert_eq!(data["tokens_admitted"], 2);
        assert_eq!(data["source_metadata"]["document"]["ordinal"], ordinal);
        assert_eq!(data["source_metadata"]["document"]["label"], label);
    }

    let exhausted = run("1");
    assert_eq!(exhausted.status.code(), Some(1));
    let events = parse_jsonl(&exhausted.stdout);
    assert_eq!(
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["run", "definition"]
    );
    let diagnostics = parse_jsonl(&exhausted.stderr);
    assert_eq!(diagnostics[0]["data"]["code"], "temp_budget_exceeded");
}

#[test]
fn documents_admitted_counts_the_documents_by_document_publishes() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus");
    fs::create_dir_all(&root).unwrap();
    for (name, text) in [
        (
            "recent.md",
            "---\nyear: 2020\n---\n\n# Methods {.methods}\n\n猫が鳥を見る。\n猫も犬を見る。\n\n\
             # Results {.results}\n\n猫は犬である。\n",
        ),
        (
            "old.md",
            "---\nyear: 2005\n---\n\n# Methods {.methods}\n\n犬が鳥を見る。\n",
        ),
        (
            "discussion.md",
            "---\nyear: 2020\n---\n\n# Discussion {.discussion}\n\n猫が鳥を見る。\n",
        ),
        ("empty.md", "---\nyear: 2020\n---\n"),
    ] {
        fs::write(root.join(name), text).unwrap();
    }
    for name in ["zoo1.md", "zoo3.md", "zoo4.md", "zoo5.md"] {
        fs::write(
            root.join(name),
            format!(
                "---\nyear: 2005\n---\n\n{}",
                "犬が鳥を見る。\n".repeat(1000)
            ),
        )
        .unwrap();
    }
    fs::write(root.join("zoo2.md"), "").unwrap();
    let artifact = directory.path().join("documents.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&built);

    let run = |prepared: bool, arguments: &[&str], clause: Option<&str>| {
        let mut command = lingrep();
        command
            .arg("--json")
            .args(arguments)
            .args(["--pattern", "cat := [lemma=猫]."]);
        if let Some(clause) = clause {
            command.args(["--where", clause]);
        }
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command.arg("--dict-path").arg(dictionary.path()).arg(&root);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        validate_query_jsonl(&output.stdout).unwrap();
        parse_jsonl(&output.stdout)
    };
    let counters = |events: &[Value]| event(events, "complete")["data"]["counters"].clone();

    for (clause, published) in [
        (
            None,
            &[
                "discussion.md",
                "old.md",
                "recent.md",
                "zoo1.md",
                "zoo3.md",
                "zoo4.md",
                "zoo5.md",
            ][..],
        ),
        (
            Some("@document.year >= 2010"),
            &["discussion.md", "recent.md"],
        ),
        (Some("@section = methods"), &["old.md", "recent.md"]),
        (
            Some("@section = methods & @document.year >= 2010"),
            &["recent.md"],
        ),
    ] {
        let mut by_document_counters = Vec::new();
        for prepared in [false, true] {
            let case = format!("clause={clause:?} prepared={prepared}");
            let events = run(prepared, &["summarize", "--by-document"], clause);
            let mut names = events
                .iter()
                .filter(|record| record["type"] == "document")
                .map(|record| {
                    let name = record["data"]["source_name"].as_str().unwrap();
                    PathBuf::from(name)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect::<Vec<_>>();
            names.sort();
            assert_eq!(names, published, "{case}");
            let by_document = counters(&events);
            assert_eq!(by_document["documents_admitted"], published.len(), "{case}");
            for arguments in [&["summarize"][..], &["matches", "--limit", "all"]] {
                let other = counters(&run(prepared, arguments, clause));
                for field in ["documents_admitted", "sentences_admitted"] {
                    assert_eq!(
                        other[field], by_document[field],
                        "{case} {arguments:?} {field}"
                    );
                }
            }
            by_document_counters.push(by_document);
        }
        assert_eq!(
            by_document_counters[0], by_document_counters[1],
            "clause={clause:?}: direct and prepared counters differ"
        );
    }
}

#[test]
fn by_document_rejects_output_and_metadata_it_cannot_publish() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("documents.jsonl");
    fs::write(&input, "{\"text\":\"猫。\"}\n").unwrap();
    for (case, json, extra) in [
        ("tsv output", false, &["--by-document"][..]),
        (
            "sentence metadata",
            true,
            &["--by-document", "--source-metadata", "@sentence.id"][..],
        ),
        (
            "metadata without --by-document",
            true,
            &["--source-metadata", "@document.id"][..],
        ),
    ] {
        let mut command = lingrep();
        if json {
            command.arg("--json");
        }
        let output = command
            .args(["summarize", "--pattern", "cat := [text=猫]."])
            .args(extra)
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg(&input)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{case}");
        assert_eq!(output.status.code(), Some(2), "{case}");
    }
}

fn sectioned_artifact(directory: &TempDir, dictionary: &MiniDictionary) -> PathBuf {
    let root = directory.path().join("corpus");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("paper.md"),
        "猫と犬。\n\n\
         # Methods {.methods}\n\n猫が鳥を見る。\n犬も鳥を見る。\n\n\
         # Results {.results}\n\n猫は犬である。\n\n\
         ::: {.discussion}\n猫が猫を見る。\n:::\n",
    )
    .unwrap();
    let artifact = directory.path().join("sections.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&built);
    artifact
}

#[test]
fn by_section_counts_matches_and_matched_sentences_under_every_active_label() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = sectioned_artifact(&directory, &dictionary);
    let catalog = directory.path().join("catalog.lx");
    fs::write(
        &catalog,
        "pattern cat := [text=猫].\npattern bird := [text=鳥].\n",
    )
    .unwrap();
    let run = |keys: &str, budget: &str| {
        lingrep_without_dictionary()
            .args(["--json", "summarize", "--by-section", "--corpus"])
            .arg(&artifact)
            .arg("--patterns")
            .arg(&catalog)
            .env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", keys)
            .args(["--max-temp-bytes", budget])
            .output()
            .unwrap()
    };
    let output = run("1024", "4194304");
    assert_success(&output);
    validate_query_jsonl(&output.stdout).unwrap();
    let events = parse_jsonl(&output.stdout);
    let sections = events
        .iter()
        .filter(|record| record["type"] == "section")
        .map(|record| record["data"].clone())
        .collect::<Vec<_>>();
    let spilled = run("1", "4194304");
    assert_success(&spilled);
    let records = parse_jsonl(&spilled.stdout);
    assert!(
        event(&records, "complete")["data"]["resources"]["temporary_storage_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "section")
            .map(|record| record["data"].clone())
            .collect::<Vec<_>>(),
        sections
    );
    let exhausted = run("1", "1");
    assert_eq!(exhausted.status.code(), Some(1));
    assert_eq!(
        parse_jsonl(&exhausted.stderr)[0]["data"]["code"],
        "temp_budget_exceeded"
    );
    assert!(exhausted.stdout.is_empty());
    let pattern = |name: &str, matches: u64, sentences: u64| serde_json::json!({"pattern": name, "matches": matches, "sentences_matched": sentences});
    let tokens = |label: Option<&str>| {
        sections
            .iter()
            .find(|section| section["label"].as_str() == label)
            .unwrap()["tokens_admitted"]
            .clone()
    };
    assert_eq!(
        sections,
        [
            serde_json::json!({
                "label": "methods", "sentences_admitted": 2, "tokens_admitted": tokens(Some("methods")),
                "patterns": [pattern("cat", 1, 1), pattern("bird", 2, 2)],
            }),
            serde_json::json!({
                "label": "results", "sentences_admitted": 2, "tokens_admitted": tokens(Some("results")),
                "patterns": [pattern("cat", 3, 2), pattern("bird", 0, 0)],
            }),
            serde_json::json!({
                "label": "discussion", "sentences_admitted": 1, "tokens_admitted": tokens(Some("discussion")),
                "patterns": [pattern("cat", 2, 1), pattern("bird", 0, 0)],
            }),
            serde_json::json!({
                "label": null, "sentences_admitted": 1, "tokens_admitted": tokens(None),
                "patterns": [pattern("cat", 1, 1), pattern("bird", 0, 0)],
            }),
        ]
    );
    for section in &sections {
        assert!(
            section["tokens_admitted"].as_u64().unwrap() > 0,
            "{section}"
        );
    }
    let complete = &event(&events, "complete")["data"]["counters"];
    assert_eq!(complete["sentences_admitted"], 5);
    assert_eq!(complete["matches_found"], 7);
}

fn partitioned_artifact(directory: &TempDir, dictionary: &MiniDictionary) -> PathBuf {
    let root = directory.path().join("partitioned");
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("paper.md"),
        "猫と犬。\n\n\
         # Methods {.methods}\n\n猫が鳥を見る。\n犬も鳥を見る。\n\n\
         # Results {.results}\n\n猫は犬である。\n犬。\n",
    )
    .unwrap();
    let artifact = directory.path().join("partitioned.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&built);
    artifact
}

#[test]
fn complete_sentences_matched_counts_the_sentences_with_a_match_record() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = partitioned_artifact(&directory, &dictionary);
    for (catalog, matches, sentences) in [
        ("pattern cat := [text=猫].\n", 3, 3),
        (
            "pattern cat := [text=猫].\npattern bird := [text=鳥].\n",
            5,
            4,
        ),
    ] {
        let path = directory.path().join("catalog.lx");
        fs::write(&path, catalog).unwrap();
        let output = lingrep_without_dictionary()
            .args(["--json", "matches", "--limit", "all", "--corpus"])
            .arg(&artifact)
            .arg("--patterns")
            .arg(&path)
            .output()
            .unwrap();
        assert_success(&output);
        validate_query_jsonl(&output.stdout).unwrap();
        let events = parse_jsonl(&output.stdout);
        let ordinals = events
            .iter()
            .filter(|record| record["type"] == "match")
            .map(|record| record["data"]["corpus_sentence_ordinal"].as_u64().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(ordinals.len(), sentences, "{catalog}");
        let counters = &event(&events, "complete")["data"]["counters"];
        let mut expected = serde_json::json!({
            "documents_admitted": 1,
            "sentences_admitted": 5,
            "sentences_matched": sentences,
            "tokens_scanned": counters["tokens_scanned"],
            "matches_found": matches,
            "records_emitted": matches,
        });
        if let Some(absent) = counters.get("sentences_proven_absent") {
            expected["sentences_proven_absent"] = absent.clone();
        }
        assert_eq!(counters, &expected, "{catalog}");
    }
}

#[test]
fn complete_sentences_matched_is_the_sum_over_partitioning_section_records() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = partitioned_artifact(&directory, &dictionary);
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "summarize",
            "--by-section",
            "--pattern",
            "cat := [text=猫].",
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&output);
    validate_query_jsonl(&output.stdout).unwrap();
    let events = parse_jsonl(&output.stdout);
    let sections = events
        .iter()
        .filter(|record| record["type"] == "section")
        .map(|record| serde_json::from_value::<SectionData>(record["data"].clone()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        sections
            .iter()
            .map(|section| (
                section.label.as_deref(),
                section.sentences_admitted,
                section.patterns[0].sentences_matched
            ))
            .collect::<Vec<_>>(),
        [
            (Some("methods"), 2, 1),
            (Some("results"), 2, 1),
            (None, 1, 1)
        ]
    );
    let counters = &event(&events, "complete")["data"]["counters"];
    assert_eq!(counters["sentences_admitted"], 5);
    assert_eq!(
        counters["sentences_matched"],
        sections
            .iter()
            .map(|section| section.patterns[0].sentences_matched)
            .sum::<u64>()
    );
}

#[test]
fn by_section_rejects_tsv_output_direct_input_and_by_document() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = sectioned_artifact(&directory, &dictionary);
    let direct = directory.path().join("corpus");
    for (case, json, prepared, extra) in [
        ("tsv output", false, true, &["--by-section"][..]),
        ("direct input", true, false, &["--by-section"][..]),
        (
            "with --by-document",
            true,
            true,
            &["--by-section", "--by-document"][..],
        ),
    ] {
        let mut command = lingrep();
        if json {
            command.arg("--json");
        }
        command
            .args(["summarize", "--pattern", "cat := [text=猫]."])
            .args(extra);
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command
                .arg("--dict-path")
                .arg(dictionary.path())
                .arg(&direct);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{case}");
        assert!(output.stdout.is_empty(), "{case}");
    }
}

#[test]
fn spilled_section_counts_publish_the_same_records_as_resident_counts() {
    let labels = || {
        let mut methods = RoaringTreemap::new();
        methods.insert_range(1..3);
        let mut results = RoaringTreemap::new();
        results.insert_range(2..5);
        vec![
            ("methods".to_owned(), methods),
            ("results".to_owned(), results),
            ("empty".to_owned(), RoaringTreemap::new()),
        ]
    };
    let sentences: [(u64, usize, &[u64]); 6] = [
        (0, 3, &[0]),
        (1, 4, &[1, 1, 2]),
        (2, 5, &[0, 2, 0]),
        (3, 2, &[]),
        (4, 6, &[3, 1]),
        (5, 1, &[2]),
    ];
    let names = ["cat", "bird", "dog", "hidden"];
    let run = |resident_key_limit: Option<usize>| {
        let budget = Arc::new(TempBudget::new(u64::MAX));
        let mut tally = match resident_key_limit {
            Some(limit) => SectionTally::with_limits(labels(), limit, 2, Arc::clone(&budget)),
            None => SectionTally::new(labels(), 16, Arc::clone(&budget)),
        }
        .unwrap();
        for (sentence, tokens, patterns) in sentences {
            tally
                .observe(sentence, 0, tokens, patterns.iter().copied())
                .unwrap();
        }
        let mut records = tally.into_records(&[2, 0, 1], &names).unwrap();
        let mut published = Vec::new();
        while let Some(record) = records.next_record().unwrap() {
            published.push(record);
        }
        (published, budget.peak_used_bytes())
    };
    let (resident, resident_temp_bytes) = run(None);
    let (spilled, spilled_temp_bytes) = run(Some(1));
    assert_eq!(resident_temp_bytes, 0);
    assert!(spilled_temp_bytes > 0, "a one-key buffer writes runs");
    assert_eq!(spilled, resident);
    let section = |label: Option<&str>, sentences, tokens, counts: [(u64, u64); 3]| SectionData {
        pattern_metadata: None,
        label: label.map(str::to_owned),
        sentences_admitted: sentences,
        tokens_admitted: tokens,
        patterns: ["cat", "bird", "dog"]
            .into_iter()
            .zip(counts)
            .map(|(pattern, (matches, sentences_matched))| PatternCount {
                pattern: pattern.to_owned(),
                matches,
                sentences_matched,
            })
            .collect(),
    };
    assert_eq!(
        resident,
        [
            section(Some("methods"), 2, 9, [(2, 1), (2, 1), (2, 2)]),
            section(Some("results"), 3, 13, [(2, 1), (1, 1), (1, 1)]),
            section(None, 2, 4, [(1, 1), (0, 0), (1, 1)]),
        ]
    );
}

fn tagged_artifact(directory: &TempDir, dictionary: &MiniDictionary) -> PathBuf {
    let input = directory.path().join("tagged.jsonl");
    fs::write(
        &input,
        "{\"text\":\"猫が猫を見る。犬。\",\"metadata\":{\"tags\":[\"x\",\"y\",\"x\"],\"year\":\"2001\"}}\n\
         {\"text\":\"猫。\",\"metadata\":{\"tags\":\"x\",\"year\":\"2002\"}}\n\
         {\"text\":\"犬が鳥を見る。\",\"metadata\":{\"year\":\"2001\"}}\n\
         {\"text\":\"猫と犬。\",\"metadata\":{\"tags\":[],\"year\":\"2002\"}}\n\
         {\"text\":\"鳥。\",\"metadata\":{\"tags\":1,\"year\":\"2003\"}}\n\
         {\"text\":\"\",\"metadata\":{\"tags\":\"x\",\"year\":\"2003\"}}\n\
         {\"text\":\"猫。猫。\",\"metadata\":{\"tags\":\"1\",\"year\":\"2003\"}}\n",
    )
    .unwrap();
    let artifact = directory.path().join("tagged.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert_success(&built);
    artifact
}

fn summarize_events(artifact: &std::path::Path, extra: &[&str]) -> Vec<Value> {
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "summarize",
            "--pattern",
            "cat := [text=猫].",
            "--corpus",
        ])
        .arg(artifact)
        .args(extra)
        .output()
        .unwrap();
    assert_success(&output);
    validate_query_jsonl(&output.stdout).unwrap();
    parse_jsonl(&output.stdout)
}

#[test]
fn by_metadata_value_records_equal_the_where_run_for_each_value() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    for (scope, values) in [
        (None, &[Some("x"), Some("y"), Some("1"), None][..]),
        (
            Some("@document.year >= 2002"),
            &[Some("x"), Some("1"), None][..],
        ),
    ] {
        let mut extra = vec!["--by-metadata", "@document.tags"];
        if let Some(scope) = scope {
            extra.extend(["--where", scope]);
        }
        let events = summarize_events(&artifact, &extra);
        let records = events
            .iter()
            .filter(|record| record["type"] == "metadata_value")
            .map(|record| {
                serde_json::from_value::<MetadataValueData>(record["data"].clone()).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            records
                .iter()
                .map(|record| record.value.as_deref())
                .collect::<Vec<_>>(),
            values,
            "{scope:?}"
        );
        for record in &records {
            assert_eq!(record.key, "@document.tags");
            let Some(value) = record.value.as_deref() else {
                let expected = if scope.is_some() {
                    (1, 1, 1, 1)
                } else {
                    (2, 2, 1, 1)
                };
                let cat = &record.patterns[0];
                assert_eq!(
                    (
                        record.documents_admitted,
                        record.sentences_admitted,
                        cat.matches,
                        cat.sentences_matched
                    ),
                    expected,
                    "{scope:?}"
                );
                continue;
            };
            let selected =
                format!("(@document.tags = \"{value}\" | @document.tags contains \"{value}\")");
            let clause =
                scope.map_or_else(|| selected.clone(), |scope| format!("{scope} & {selected}"));
            let oracle = summarize_events(&artifact, &["--where", &clause]);
            let counters = &event(&oracle, "complete")["data"]["counters"];
            let matched = lingrep_without_dictionary()
                .args([
                    "--json",
                    "matches",
                    "--pattern",
                    "cat := [text=猫].",
                    "--corpus",
                ])
                .arg(&artifact)
                .args(["--where", &clause])
                .output()
                .unwrap();
            assert_success(&matched);
            let matched = parse_jsonl(&matched.stdout)
                .into_iter()
                .filter(|record| record["type"] == "match")
                .map(|record| record["data"]["corpus_sentence_ordinal"].as_u64().unwrap())
                .collect::<Vec<_>>();
            let matched_sentences = matched
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            assert_eq!(counters["sentences_matched"], matched_sentences, "{clause}");
            assert_eq!(
                serde_json::to_value(record).unwrap(),
                serde_json::json!({
                    "key": "@document.tags",
                    "value": value,
                    "documents_admitted": counters["documents_admitted"],
                    "sentences_admitted": counters["sentences_admitted"],
                    "tokens_admitted": counters["tokens_scanned"],
                    "patterns": [{
                        "pattern": "cat",
                        "matches": matched.len(),
                        "sentences_matched": matched_sentences,
                    }],
                }),
                "{clause}"
            );
        }
        let complete = &event(&events, "complete")["data"]["counters"];
        let plain = summarize_events(&artifact, &extra[2..]);
        assert_eq!(complete, &event(&plain, "complete")["data"]["counters"]);
        assert_eq!(summary_events(&events), summary_events(&plain));
    }
}

#[test]
fn by_metadata_rejects_other_owners_tsv_output_direct_input_and_other_groupings() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let direct = directory.path().join("tagged.jsonl");
    for (case, json, prepared, extra) in [
        (
            "@sentence key",
            true,
            true,
            &["--by-metadata", "@sentence.tags"][..],
        ),
        ("bare key", true, true, &["--by-metadata", "tags"][..]),
        (
            "empty key",
            true,
            true,
            &["--by-metadata", "@document."][..],
        ),
        (
            "tsv output",
            false,
            true,
            &["--by-metadata", "@document.tags"][..],
        ),
        (
            "direct input",
            true,
            false,
            &["--by-metadata", "@document.tags"][..],
        ),
        (
            "with --by-document",
            true,
            true,
            &["--by-metadata", "@document.tags", "--by-document"][..],
        ),
        (
            "with --by-section",
            true,
            true,
            &["--by-metadata", "@document.tags", "--by-section"][..],
        ),
    ] {
        let mut command = lingrep();
        if json {
            command.arg("--json");
        }
        command
            .args(["summarize", "--pattern", "cat := [text=猫]."])
            .args(extra);
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command
                .arg("--dict-path")
                .arg(dictionary.path())
                .arg(&direct);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{case}");
        assert!(output.stdout.is_empty(), "{case}");
    }
}

#[test]
fn metadata_groups_spill_even_without_hits_and_charge_both_commands() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("values.jsonl");
    let label = |i: usize| format!("文書-{}", 1000 - i);
    let documents = (0..520)
        .map(|i| {
            serde_json::json!({
                "text": if i == 519 { "猫。" } else { "犬。" },
                "metadata": { "tags": [label(i), "all", label(i)] }
            })
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&input, documents).unwrap();
    let artifact = directory.path().join("values.lingcorpus");
    assert_success(
        &lingrep()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .arg("--output")
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );
    let catalog = directory.path().join("cat.lx");
    fs::write(&catalog, "cat := [text=猫].").unwrap();
    let table = directory.path().join("values.lingtable");
    write_table(&artifact, &catalog, &table);
    for command in ["summarize", "table"] {
        let run = |budget| {
            let mut cmd = lingrep_without_dictionary();
            cmd.args(["--json", command]);
            if command == "table" {
                cmd.arg(&table).args(["--entry", "cat=猫"]);
            }
            cmd.env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", "64")
                .args([
                    "--by-metadata",
                    "@document.tags",
                    "--max-temp-bytes",
                    budget,
                    "--patterns",
                ])
                .arg(&catalog)
                .arg("--corpus")
                .arg(&artifact)
                .output()
                .unwrap()
        };
        let ok = run("10000000");
        assert_success(&ok);
        let values = parse_jsonl(&ok.stdout)
            .into_iter()
            .filter(|row| row["type"] == "metadata_value")
            .map(|row| row["data"].clone())
            .collect::<Vec<_>>();
        assert_eq!(values.len(), 521);
        for (i, row) in values.iter().enumerate() {
            let expected = if i == 1 {
                "all".to_owned()
            } else {
                label(i.saturating_sub(1))
            };
            assert_eq!(row["value"], expected);
            assert_eq!(row["documents_admitted"], if i == 1 { 520 } else { 1 });
            let count = if command == "table" {
                &row["entry"]["count"]
            } else {
                &row["patterns"][0]["matches"]
            };
            assert_eq!(*count, u64::from(i == 1 || i == 520));
        }
        let failed = run("1");
        assert_eq!(failed.status.code(), Some(1), "{command}");
        assert_eq!(
            parse_jsonl(&failed.stderr)[0]["data"]["code"],
            "temp_budget_exceeded"
        );
        assert!(
            parse_jsonl(&failed.stdout)
                .iter()
                .all(|r| r["type"] != "metadata_value" && r["type"] != "complete")
        );
    }
}

#[test]
fn spilled_metadata_value_counts_publish_the_same_records_as_resident_counts() {
    let strings = |values: &[&str]| values.iter().map(|value| (*value).to_owned()).collect();
    let documents = || {
        vec![
            (0..2, strings(&["a", "b", "a"])),
            (2..2, strings(&["unseen"])),
            (2..4, strings(&["b"])),
            (4..5, strings(&[])),
            (5..7, strings(&["a"])),
        ]
    };
    let sentences: [(u64, usize, &[u64]); 6] = [
        (0, 3, &[0]),
        (1, 4, &[1, 1, 2]),
        (2, 5, &[0, 2, 0]),
        (4, 6, &[3, 1]),
        (5, 1, &[2]),
        (6, 2, &[]),
    ];
    let names = ["cat", "bird", "dog", "hidden"];
    let run = |resident_key_limit: Option<usize>| {
        let budget = Arc::new(TempBudget::new(u64::MAX));
        let key = "@document.tags".to_owned();
        let mut tally = match resident_key_limit {
            Some(limit) => {
                MetadataValueTally::with_limits(key, documents(), limit, 2, Arc::clone(&budget))
            }
            None => MetadataValueTally::new(key, documents(), 16, Arc::clone(&budget)),
        }
        .unwrap();
        for (sentence, tokens, patterns) in sentences {
            tally
                .observe(sentence, tokens, patterns.iter().copied())
                .unwrap();
        }
        let mut records = tally.into_records(&[2, 0, 1], &names).unwrap();
        let mut published = Vec::new();
        while let Some(record) = records.next_record().unwrap() {
            published.push(record);
        }
        (published, budget.peak_used_bytes())
    };
    let (resident, resident_temp_bytes) = run(None);
    let (spilled, spilled_temp_bytes) = run(Some(1));
    assert_eq!(resident_temp_bytes, 0);
    assert!(spilled_temp_bytes > 0, "a one-key buffer writes runs");
    assert_eq!(spilled, resident);
    let value = |value: Option<&str>, documents, sentences, tokens, counts: [(u64, u64); 3]| {
        MetadataValueData {
            key: "@document.tags".to_owned(),
            value: value.map(str::to_owned),
            documents_admitted: documents,
            sentences_admitted: sentences,
            tokens_admitted: tokens,
            patterns: ["cat", "bird", "dog"]
                .into_iter()
                .zip(counts)
                .map(|(pattern, (matches, sentences_matched))| PatternCount {
                    pattern: pattern.to_owned(),
                    matches,
                    sentences_matched,
                })
                .collect(),
        }
    };
    assert_eq!(
        resident,
        [
            value(Some("a"), 2, 4, 10, [(1, 1), (2, 1), (2, 2)]),
            value(Some("b"), 2, 3, 12, [(3, 2), (2, 1), (2, 2)]),
            value(None, 1, 1, 6, [(0, 0), (1, 1), (0, 0)]),
        ]
    );
}

fn summary_events(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|record| record["type"] == "summary")
        .collect()
}

fn semantic_summary_events(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|record| matches!(record["type"].as_str(), Some("pattern" | "summary")))
        .cloned()
        .collect()
}

fn event<'a>(events: &'a [Value], kind: &str) -> &'a Value {
    events.iter().find(|record| record["type"] == kind).unwrap()
}

struct OneBatchSource(Option<ExecutionBatch>);

impl SentenceBatchSource for OneBatchSource {
    fn wants_lookahead(&self) -> bool {
        false
    }

    fn next_batch(
        &mut self,
        _limits: &ExecutionLimits,
    ) -> Result<Option<ExecutionBatch>, ExecutionError> {
        Ok(self.0.take())
    }
}

struct RequiredSurfaceSink;

impl MatchSink for RequiredSurfaceSink {
    type Error = ExecutionError;

    fn push(
        &mut self,
        location: &SentenceLocation,
        sentence: &dyn TokenSequence,
        matches: &[Match],
    ) -> Result<SinkControl, ExecutionError> {
        for matched in matches {
            matched_surface(sentence, matched.start..matched.end, location)?;
        }
        Ok(SinkControl::Continue {
            records_emitted: matches.len(),
        })
    }
}

fn compile_matcher(source: &str) -> CompiledCatalog {
    compile_catalog(
        PatternSource::named("summary-differential.lx", source),
        CompileLimits::default(),
    )
    .unwrap()
    .matcher
}

fn execute_surface<S, F>(
    source: S,
    tokenize: F,
    matcher: &CompiledCatalog,
) -> Result<RunOutcome, ExecutionError>
where
    S: SentenceBatchSource + Send,
    F: Fn(&str) -> Vec<TokenInfo> + Sync,
{
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let mut sink = RequiredSurfaceSink;
    let mut progress = |_, _: &RequiredSurfaceSink| {};
    let mut observer = |_: TokenizedBatchObservation| Ok(());
    execute_fixture(
        source,
        tokenize,
        matcher,
        &pool,
        &ExecutionLimits::default(),
        1,
        &CancellationFlag::new(),
        &mut sink,
        &mut progress,
        &mut observer,
        lingrep_core::execution::PolicySelection::Apply,
        &SentenceAdmission::All,
    )
}

struct QueryFixture {
    _directory: TempDir,
    root: PathBuf,
    artifact: PathBuf,
    patterns: PathBuf,
    dictionary: MiniDictionary,
}

impl QueryFixture {
    fn new() -> Self {
        let dictionary = MiniDictionary::new();
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("corpus");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::write(root.join("a.md"), "猫。\n犬。\n").unwrap();
        fs::hard_link(root.join("a.md"), root.join("alias.md")).unwrap();
        fs::write(root.join("nested/b.md"), "猫。\n犬。\n").unwrap();
        let external = directory.path().join("external.md");
        fs::write(&external, "犬。\n").unwrap();
        std::os::unix::fs::symlink(&external, root.join("nested/external.md")).unwrap();
        let patterns = directory.path().join("patterns.lx");
        fs::write(
            &patterns,
            "pattern z_animal := [text in {猫, 犬}].\n\
             pattern a_punctuation := [text=。].\n",
        )
        .unwrap();
        let artifact = directory.path().join("fixture.lingcorpus");
        let build = lingrep()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .args(["--output"])
            .arg(&artifact)
            .arg(&root)
            .output()
            .unwrap();
        assert_success(&build);
        Self {
            _directory: directory,
            root,
            artifact,
            patterns,
            dictionary,
        }
    }

    fn direct_jsonl(&self) -> std::process::Output {
        lingrep()
            .arg("--json")
            .arg("summarize")
            .arg("--patterns")
            .arg(&self.patterns)
            .args(["--dict-path"])
            .arg(self.dictionary.path())
            .arg(&self.root)
            .output()
            .unwrap()
    }

    fn prepared_jsonl(&self) -> std::process::Output {
        lingrep()
            .arg("--json")
            .args(["summarize", "--patterns"])
            .arg(&self.patterns)
            .args(["--corpus"])
            .arg(&self.artifact)
            .output()
            .unwrap()
    }
}

/// A catalog authored for one dictionary and run against another is reported,
/// and the run still succeeds.
///
/// The notice exists because this failure is otherwise invisible: one catalog over one set
/// of sentences reports the same match count under `unidic-cwj-202512` and
/// `unidic-kinsei-edo-202512` while 37 token analyses differ underneath. A
/// count that stays equal is indistinguishable from a correct one.
#[test]
fn a_catalog_bound_to_another_dictionary_warns_without_failing() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(&corpus, "{\"sentences\":[\"猫。\"]}\n").unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "analyzer: { family: \"vibrato\", resource: \"unidic-kinsei-edo\" }\npattern animal := [text=猫].\n",
    )
    .unwrap();

    let output = lingrep()
        .arg("summarize")
        .arg("--patterns")
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "animal\t1\t猫\t1\n",
        "the notice must not disturb the result stream"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("warning[dictionary_binding_mismatch]"),
        "expected a binding notice; got {stderr}"
    );
    assert!(
        stderr.contains("resource `mini`") && stderr.contains("loaded as `mini`"),
        "the notice must name the loaded analyzer resource; got {stderr}"
    );

    let json = lingrep()
        .arg("summarize")
        .arg("--patterns")
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--json"])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_success(&json);
    let diagnostics = crate::support::parse_jsonl(&json.stderr);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(
        diagnostics[0]["data"]["code"],
        "dictionary_binding_mismatch"
    );
    assert_eq!(diagnostics[0]["data"]["severity"], "warning");
}

/// The common case must stay quiet, or the notice trains people to ignore it.
#[test]
fn a_catalog_bound_to_the_loaded_dictionary_is_silent() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(&corpus, "{\"sentences\":[\"猫。\"]}\n").unwrap();
    let loaded = dictionary.path();
    let declared = lingrep::dictionary_binding::dictionary_name_from_path(
        loaded.to_str().expect("dictionary path is UTF-8"),
    )
    .expect("the test dictionary path names a dictionary");
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        format!(
            "analyzer: {{ family: \"vibrato\", resource: \"{}\" }}\npattern animal := [text=猫].\n",
            lingrep::dictionary_binding::strip_release_version(declared)
        ),
    )
    .unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(loaded)
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stderr.contains("dictionary_binding_mismatch"),
        "a matching binding must be silent; got {stderr}"
    );
}

/// Two surface realizations of one collocation become one summary row.
///
/// Over 500 documents, surface keying yields 91,562 rows where capture keying
/// yields 71,360 pairs, and 実験を行う alone is published as seven rows ranked
/// 2 through 11,182.
#[test]
fn a_declared_key_groups_two_inflections_of_one_collocation_into_one_row() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"実験を行った。\",\"実験を行う。\"]}\n",
    )
    .unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "key: [$noun.lemma, $verb.lemma]\npattern wo := (?<noun> [unidic.pos1=名詞]) [text=を] (?<verb> [unidic.pos1=動詞]).\n",
    )
    .unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    // The compact JSON object contains quotes, so `write_tsv_field` applies
    // RFC-4180 quoting. That keeps the summary TSV at its fixed four columns;
    // the authored field names make the tuple self-describing without changing
    // the grouping this test protects.
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "wo\t1\t\"{\"\"$noun.lemma\"\":\"\"実験\"\",\"\"$verb.lemma\"\":\"\"行う\"\"}\"\t2\n",
        "行っ and 行う are one (noun, verb) pair and must be one row with count 2"
    );
}

/// A prepared summary groups on `lemma`, which no predicate in the catalog
/// mentions.
///
/// A prepared run reconstructs only the token attributes it asked the artifact
/// for. Everything the *matcher* needs is derivable from the automaton, but a
/// `key:` is read by publication and is invisible to it — so a projection
/// narrowed to the automaton's requirements would leave `lemma` unset, and this
/// summary would group 行っ and 行う as two rows instead of one, silently and
/// only on the prepared path.
///
/// The direct path is the control: it always has every attribute, so the two
/// outputs being byte-identical is the property worth asserting.
#[test]
fn a_prepared_summary_keyed_on_a_non_matcher_attribute_matches_the_direct_one() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.md"), "実験を行った。\n実験を行う。\n").unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "key: [$noun.lemma, $verb.lemma]\npattern wo := (?<noun> [unidic.pos1=名詞]) [text=を] (?<verb> [unidic.pos1=動詞]).\n",
    )
    .unwrap();
    let artifact = directory.path().join("keyed.lingcorpus");
    let build = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);

    let direct = lingrep()
        .arg("summarize")
        .arg("--patterns")
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg("--tsv")
        .arg(&root)
        .output()
        .unwrap();
    let prepared = lingrep_without_dictionary()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--tsv", "--corpus"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&direct);
    assert_success(&prepared);

    assert_eq!(
        String::from_utf8(prepared.stdout).unwrap(),
        String::from_utf8(direct.stdout).unwrap(),
        "the prepared summary lost an attribute the key needs"
    );
}

/// A keyed row names its fields and preserves their authored order. That order
/// is part of the tuple's grouping identity rather than a load-bearing external
/// column convention.
#[test]
fn a_keyed_row_names_its_fields_and_preserves_authored_identity_order() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(&corpus, "{\"sentences\":[\"実験を行った。\"]}\n").unwrap();
    let patterns = directory.path().join("patterns.lx");
    // Authored verb-then-noun; publication must retain that identity order.
    fs::write(
        &patterns,
        "key: [$verb.lemma, $noun.lemma]\npattern wo := (?<noun> [unidic.pos1=名詞]) [text=を] (?<verb> [unidic.pos1=動詞]).\n",
    )
    .unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "wo\t1\t\"{\"\"$verb.lemma\"\":\"\"行う\"\",\"\"$noun.lemma\"\":\"\"実験\"\"}\"\t1\n",
        "authored projection order is the published tuple order"
    );
}

/// Without the key the same corpus produces two rows. This is the control: it
/// pins that the difference above comes from the declaration, not from the
/// fixture.
#[test]
fn without_a_key_the_same_corpus_produces_two_surface_rows() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"実験を行った。\",\"実験を行う。\"]}\n",
    )
    .unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "pattern wo := (?<noun> [unidic.pos1=名詞]) [text=を] (?<verb> [unidic.pos1=動詞]).\n",
    )
    .unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "wo\t1\t実験を行う\t1\nwo\t2\t実験を行っ\t1\n"
    );
}

/// A record whose key capture did not participate is dropped from keyed output
/// and counted, never folded in under a partial key.
#[test]
fn an_unkeyable_record_is_dropped_from_keyed_output_and_counted() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"実験を行った。\",\"調査を行った。\"]}\n",
    )
    .unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "key: [$noun.lemma]\npattern wo := ((?<noun> [text=実験]) | [text=調査]) [text=を] [unidic.pos1=動詞].\n",
    )
    .unwrap();

    let output = lingrep()
        .arg("--json")
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    let events = parse_jsonl(&output.stdout);
    let complete = event(&events, "complete");
    assert_eq!(complete["data"]["counters"]["matches_found"], 2);
    assert_eq!(
        complete["data"]["counters"]["records_unkeyed"], 1,
        "the 調査 branch carries no $noun and must be counted, not silently kept"
    );
    let rows: Vec<&Value> = events
        .iter()
        .filter(|record| record["type"] == "summary")
        .collect();
    assert_eq!(rows.len(), 1, "only the keyable record is summarized");
    assert_eq!(rows[0]["data"]["group"]["kind"], "key");
    assert_eq!(rows[0]["data"]["group"]["fields"][0]["name"], "$noun.lemma");
    assert_eq!(rows[0]["data"]["group"]["fields"][0]["value"], "実験");
}

/// A `join` transform makes the *unit* the grouping value, not the span it was
/// built from.
///
/// 行った and 行う are one construction because the transform says so. Grouping
/// on the span would count the two
/// realizations separately even though the catalog declares them equal, which
/// is the same defect capture keying fixed for collocations.
#[test]
fn a_join_transform_groups_by_the_rendered_unit_rather_than_the_span() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"実験を行った。\",\"実験を行う。\"]}\n",
    )
    .unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "transform: [{op: \"drop_edge\", edge: \"trailing\", drop: \"[unidic.pos1=助動詞]\"}, {op: \"substitute\", component: \"last\", attr: \"lemma\"}, {op: \"join\"}]\npattern wo := [unidic.pos1=名詞] [text=を] [unidic.pos1=動詞] [unidic.pos1=助動詞]*.\n",
    )
    .unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "wo\t1\t実験を行う\t2\n",
        "the unit 実験を行う is one row; the spans 実験を行っ and 実験を行う are not"
    );
}

/// A pattern that renames itself still finds its own policy.
///
/// `output_name` runs last, so a published record carries a name the
/// policy map does not contain. Looking the key up by the published name finds
/// nothing and unkeys every record of exactly the definitions that renamed
/// themselves — a failure that is invisible unless both keys are declared
/// together.
#[test]
fn a_key_is_found_on_a_pattern_that_also_declares_an_output_name() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    fs::write(
        &corpus,
        "{\"sentences\":[\"実験を行った。\",\"実験を行う。\"]}\n",
    )
    .unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(
        &patterns,
        "key: [$noun.lemma, $verb.lemma]\noutput_name: \"collocation\"\npattern wo := (?<noun> [unidic.pos1=名詞]) [text=を] (?<verb> [unidic.pos1=動詞]).\n",
    )
    .unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .args(["--tsv"])
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "collocation\t1\t\"{\"\"$noun.lemma\"\":\"\"実験\"\",\"\"$verb.lemma\"\":\"\"行う\"\"}\"\t2\n",
        "the renamed pattern must still be keyed by its own declaration"
    );
}

fn summarize_shared_output_name(pattern_source: &str, sentences: &[&str]) -> String {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let corpus = directory.path().join("corpus.jsonl");
    let document = serde_json::json!({ "sentences": sentences });
    fs::write(&corpus, format!("{document}\n")).unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, pattern_source).unwrap();

    let output = lingrep()
        .args(["summarize", "--patterns"])
        .arg(&patterns)
        .args(["--dict-path"])
        .arg(dictionary.path())
        .arg("--tsv")
        .arg(&corpus)
        .output()
        .unwrap();

    assert_success(&output);
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn shared_output_name_key_schema_order_is_independent_of_corpus_order() {
    let patterns = r#"key: [text]
output_name: "shared"
pattern cat := [text=猫].

key: [norm]
output_name: "shared"
pattern dog := [text=犬].
"#;
    // Ranked by key schema, and `norm` precedes `text` where it followed
    // `form`. The claim under test is that the order does not depend on
    // corpus order, which is unchanged.
    let expected = concat!(
        "shared\t1\t\"{\"\"norm\"\":\"\"犬\"\"}\"\t1\n",
        "shared\t2\t\"{\"\"text\"\":\"\"猫\"\"}\"\t1\n",
    );

    assert_eq!(
        summarize_shared_output_name(patterns, &["猫。", "犬。"]),
        expected
    );
    assert_eq!(
        summarize_shared_output_name(patterns, &["犬。", "猫。"]),
        expected
    );
}

#[test]
fn shared_output_name_aggregates_symmetric_definitions_without_downstream_summing() {
    let patterns = r#"key: [text]
output_name: "shared"
pattern left := [text=猫].

key: [text]
output_name: "shared"
pattern right := [text=猫].
"#;

    assert_eq!(
        summarize_shared_output_name(patterns, &["猫。"]),
        "shared\t1\t\"{\"\"text\"\":\"\"猫\"\"}\"\t2\n"
    );
}

#[test]
fn shared_output_name_mixed_group_kind_order_is_independent_of_corpus_order() {
    let patterns = r#"key: [text]
output_name: "shared"
pattern cat := [text=猫].

output_name: "shared"
pattern dog := [text=犬].
"#;
    let expected = concat!(
        "shared\t1\t犬\t1\n",
        "shared\t2\t\"{\"\"text\"\":\"\"猫\"\"}\"\t1\n",
    );

    assert_eq!(
        summarize_shared_output_name(patterns, &["猫。", "犬。"]),
        expected
    );
    assert_eq!(
        summarize_shared_output_name(patterns, &["犬。", "猫。"]),
        expected
    );
}

#[test]
fn published_order_follows_value_text_rather_than_first_encounter() {
    // Values are interned in first-encounter order, so the ids these five
    // surfaces carry through the scan run backwards against their text. What
    // is published must still be the order of the text, which is what the
    // lexicographic rank rewrite between the two phases exists to guarantee.
    // A resident limit of one sends every key through the run codec and the
    // merge, so the assertion covers the spilled representation and not just
    // an in-memory sort.
    let input = [(0, "な"), (0, "た"), (0, "さ"), (0, "か"), (0, "あ")];
    let rows = summarize_fixture(&input, 1, u64::MAX, None).unwrap();

    let surfaces = rows.iter().map(|row| row.group.clone()).collect::<Vec<_>>();
    assert_eq!(
        surfaces,
        ["あ", "か", "さ", "た", "な"].map(|value| AggregationGroup::Surface(value.into()))
    );
    assert!(rows.iter().all(|row| row.count == 1));
}

#[test]
fn a_projected_key_orders_element_wise_on_value_text() {
    // Every element of a key carries its own value identity, so a rank rewrite
    // that reached only the first one would order these three by their second
    // field's first-encounter id instead of its text.
    let group = |first: &str, second: &str| {
        AggregationGroup::Key(vec![
            ProjectedKeyField {
                name: "first".into(),
                value: first.to_owned(),
            },
            ProjectedKeyField {
                name: "second".into(),
                value: second.to_owned(),
            },
        ])
    };
    let rows = finalize_groups(&[group("む", "あ"), group("あ", "む"), group("あ", "あ")]);

    let published = rows.iter().map(|row| row.group.clone()).collect::<Vec<_>>();
    assert_eq!(
        published,
        [group("あ", "あ"), group("あ", "む"), group("む", "あ")]
    );
}

const TABLE_CATALOG: &str = "cat := [text=猫].\n\
    key: [text]\n\
    pattern word := [].\n\
    pattern pair := [] [].\n";

fn table_events(
    table: &std::path::Path,
    catalog: &std::path::Path,
    artifact: &std::path::Path,
    extra: &[&str],
) -> std::process::Output {
    lingrep_without_dictionary()
        .args(["--json", "table"])
        .arg(table)
        .arg("--patterns")
        .arg(catalog)
        .arg("--corpus")
        .arg(artifact)
        .args(extra)
        .output()
        .unwrap()
}

fn write_table(
    artifact: &std::path::Path,
    catalog: &std::path::Path,
    table: &std::path::Path,
) -> Vec<Value> {
    let output = lingrep_without_dictionary()
        .args(["--json", "summarize", "--patterns"])
        .arg(catalog)
        .arg("--corpus")
        .arg(artifact)
        .arg("--write-table")
        .arg(table)
        .output()
        .unwrap();
    assert_success(&output);
    validate_query_jsonl(&output.stdout).unwrap();
    parse_jsonl(&output.stdout)
}

#[test]
fn table_rows_equal_summarize_where_and_by_document_works() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("tagged.table.lingtable");
    let events = write_table(&artifact, &catalog, &table);
    assert!(summary_events(&events).is_empty());
    assert_eq!(
        event(&events, "complete")["data"]["counters"]["records_emitted"],
        0
    );

    let summarize = |extra: &[&str]| {
        let output = lingrep_without_dictionary()
            .args(["--json", "summarize", "--patterns"])
            .arg(&catalog)
            .arg("--corpus")
            .arg(&artifact)
            .args(extra)
            .output()
            .unwrap();
        assert_success(&output);
        parse_jsonl(&output.stdout)
    };
    for clause in [
        None,
        Some("@document.year = 2001"),
        Some("@document.year >= 2002"),
        Some("@document.tags contains x & @document.year != 2003"),
        Some("@document.year = 1999"),
    ] {
        for top in [None, Some("1")] {
            let mut extra = Vec::new();
            if let Some(clause) = clause {
                extra.extend(["--where", clause]);
            }
            if let Some(top) = top {
                extra.extend(["--top", top]);
            }
            let output = table_events(&table, &catalog, &artifact, &extra);
            assert_success(&output);
            let records = parse_jsonl(&output.stdout);
            for record in &records {
                serde_json::from_value::<lingrep::protocol::table::TableEnvelope>(record.clone())
                    .unwrap();
            }
            let rows = records
                .iter()
                .filter(|record| record["type"] == "row")
                .map(|record| &record["data"])
                .collect::<Vec<_>>();
            let expected = summarize(&extra);
            let expected = summary_events(&expected);
            assert_eq!(
                rows.iter()
                    .map(|row| (&row["pattern"], &row["group"], &row["count"], &row["rank"]))
                    .collect::<Vec<_>>(),
                expected
                    .iter()
                    .map(|record| {
                        let data = &record["data"];
                        (
                            &data["pattern"],
                            &data["group"],
                            &data["count"],
                            &data["rank"],
                        )
                    })
                    .collect::<Vec<_>>(),
                "{clause:?} top {top:?}"
            );

            let mut by_document = vec!["--by-document"];
            by_document.extend(clause.iter().flat_map(|clause| ["--where", *clause]));
            let by_document = summarize(&by_document);
            let mut works = BTreeMap::<(String, String), u64>::new();
            for record in summary_events(&by_document) {
                let data = &record["data"];
                *works
                    .entry((data["pattern"].to_string(), data["group"].to_string()))
                    .or_default() += 1;
            }
            for row in &rows {
                assert_eq!(
                    row["works"],
                    works[&(row["pattern"].to_string(), row["group"].to_string())],
                    "{clause:?}"
                );
            }

            let mut all = vec!["--top", "all"];
            all.extend(clause.iter().flat_map(|clause| ["--where", *clause]));
            let all = summarize(&all);
            let expected_patterns = ["cat", "word", "pair"]
                .map(|pattern| {
                    let occurrences = summary_events(&all)
                        .iter()
                        .filter(|record| record["data"]["pattern"] == pattern)
                        .map(|record| record["data"]["count"].as_u64().unwrap())
                        .sum::<u64>();
                    let works = summary_events(&by_document)
                        .iter()
                        .filter(|record| record["data"]["pattern"] == pattern)
                        .map(|record| record["data"]["document"].as_u64().unwrap())
                        .collect::<std::collections::BTreeSet<_>>()
                        .len();
                    serde_json::json!({
                        "schema": "lingrep.table/v1",
                        "type": "pattern",
                        "data": {"pattern": pattern, "occurrences": occurrences, "works": works},
                    })
                })
                .to_vec();
            assert_eq!(records[1..=3], expected_patterns, "{clause:?} top {top:?}");
            if clause == Some("@document.year = 1999") {
                assert!(
                    expected_patterns
                        .iter()
                        .all(|record| record["data"]["occurrences"] == 0),
                    "the clause admits nothing"
                );
            } else {
                assert!(
                    expected_patterns
                        .iter()
                        .any(|record| record["data"]["occurrences"] != 0),
                    "{clause:?} admits a match"
                );
            }
            let documents = by_document
                .iter()
                .filter(|record| record["type"] == "document")
                .map(|record| &record["data"])
                .collect::<Vec<_>>();
            let complete = &event(&records, "complete")["data"];
            assert_eq!(
                complete["documents_admitted"],
                documents.len(),
                "{clause:?}"
            );
            for (field, document_field) in [
                ("tokens_admitted", "tokens_admitted"),
                ("sentences_admitted", "sentences_admitted"),
            ] {
                assert_eq!(
                    complete[field],
                    documents
                        .iter()
                        .map(|document| document[document_field].as_u64().unwrap())
                        .sum::<u64>(),
                    "{clause:?} {field}"
                );
            }
        }
    }
}

const KEYED_TABLE_CATALOG: &str = "key: [$a.text, $b.text, $c.text]\n\
    pattern tri := (?<a> []) (?<b> []) (?<c> []).\n\
    key: [text]\n\
    pattern word := [].\n";

fn keyed_summary(
    artifact: &std::path::Path,
    catalog: &std::path::Path,
    clause: Option<&str>,
    fields: &[(&str, &str)],
    by_document: bool,
) -> Vec<Value> {
    let mut command = lingrep_without_dictionary();
    command.args(["--json", "summarize", "--top", "all"]);
    if by_document {
        command.arg("--by-document");
    }
    command
        .arg("--patterns")
        .arg(catalog)
        .arg("--corpus")
        .arg(artifact);
    if let Some(clause) = clause {
        command.args(["--where", clause]);
    }
    let output = command.output().unwrap();
    assert_success(&output);
    summary_events(&parse_jsonl(&output.stdout))
        .iter()
        .map(|record| record["data"].clone())
        .filter(|data| data["pattern"] == "tri")
        .filter(|data| {
            fields.iter().all(|(name, value)| {
                data["group"]["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|field| field["name"] == *name && field["value"] == *value)
            })
        })
        .collect()
}

#[test]
fn table_key_subset_sums_exactly_equal_fields_and_shares_rows_before_top() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("keyed.lx");
    fs::write(&catalog, KEYED_TABLE_CATALOG).unwrap();
    let table = directory.path().join("keyed.lingtable");
    write_table(&artifact, &catalog, &table);
    for clause in [
        None,
        Some("@document.year = 2001"),
        Some("@document.year = 1999"),
    ] {
        for (fields, top) in [
            (&[("$a.text", "猫"), ("$b.text", "が")][..], None),
            (&[("$a.text", "猫")][..], Some(1)),
            (&[("$a.text", "猫が")][..], None),
        ] {
            let case = format!("{clause:?} {fields:?} {top:?}");
            let expected = keyed_summary(&artifact, &catalog, clause, fields, false);
            let occurrences = expected
                .iter()
                .map(|data| data["count"].as_u64().unwrap())
                .sum::<u64>();
            let works = keyed_summary(&artifact, &catalog, clause, fields, true)
                .iter()
                .map(|data| data["document"].as_u64().unwrap())
                .collect::<std::collections::BTreeSet<_>>()
                .len();
            let keys = fields
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>();
            let top_text = top.map(|top: usize| top.to_string());
            let mut extra = vec!["--select", "tri"];
            for key in &keys {
                extra.extend(["--key", key.as_str()]);
            }
            extra.extend(clause.iter().flat_map(|clause| ["--where", *clause]));
            extra.extend(top_text.iter().flat_map(|top| ["--top", top.as_str()]));
            let output = table_events(&table, &catalog, &artifact, &extra);
            assert_success(&output);
            let records = parse_jsonl(&output.stdout);
            for record in &records {
                serde_json::from_value::<lingrep::protocol::table::TableEnvelope>(record.clone())
                    .unwrap();
            }
            let of = |kind: &str| {
                records
                    .iter()
                    .filter(|record| record["type"] == kind)
                    .map(|record| record["data"].clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                of("pattern")
                    .iter()
                    .map(|data| data["pattern"].clone())
                    .collect::<Vec<_>>(),
                ["tri"],
                "{case}"
            );
            assert_eq!(
                of("subset"),
                [serde_json::json!({
                    "pattern": "tri",
                    "key": fields
                        .iter()
                        .map(|(name, value)| serde_json::json!({"name": name, "value": value}))
                        .collect::<Vec<_>>(),
                    "occurrences": occurrences,
                    "works": works,
                    "entries": expected.len(),
                })],
                "{case}"
            );
            let rows = of("row");
            let expected_rows = expected
                .iter()
                .take(top.unwrap_or(usize::MAX))
                .enumerate()
                .map(|(rank, data)| {
                    (
                        rank + 1,
                        data["group"].clone(),
                        data["count"].as_u64().unwrap(),
                        data["count"].as_u64().unwrap() as f64 / occurrences as f64,
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                rows.iter()
                    .map(|row| (
                        row["rank"].as_u64().unwrap() as usize,
                        row["group"].clone(),
                        row["count"].as_u64().unwrap(),
                        row["share"].as_f64().unwrap(),
                    ))
                    .collect::<Vec<_>>(),
                expected_rows,
                "{case}"
            );
        }
    }

    let unkeyed = table_events(&table, &catalog, &artifact, &["--select", "tri"]);
    assert_success(&unkeyed);
    let unkeyed = parse_jsonl(&unkeyed.stdout);
    assert!(unkeyed.iter().all(|record| record["type"] != "subset"));
    assert!(
        unkeyed
            .iter()
            .filter(|record| record["type"] == "row")
            .all(|record| record["data"]["pattern"] == "tri"
                && record["data"].get("share").is_none())
    );

    for (case, extra, diagnostic) in [
        (
            "unknown field",
            &["--select", "tri", "--key", "$a.lemma=猫"][..],
            "$a.lemma",
        ),
        ("unknown pattern", &["--select", "nope"][..], "nope"),
        (
            "no field",
            &["--select", "tri", "--key", "=猫"][..],
            "FIELD=VALUE",
        ),
        (
            "key without select",
            &["--key", "$a.text=猫"][..],
            "--select",
        ),
    ] {
        let output = table_events(&table, &catalog, &artifact, extra);
        assert_eq!(output.status.code(), Some(2), "{case}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{case}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let text = lingrep_without_dictionary()
        .arg("table")
        .arg(&table)
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .args([
            "--select",
            "tri",
            "--key",
            "$a.text=猫",
            "--key",
            "$b.text=が",
        ])
        .output()
        .unwrap();
    assert_success(&text);
    let stdout = String::from_utf8(text.stdout).unwrap();
    let lines = stdout.lines().collect::<Vec<_>>();
    assert!(lines[0].starts_with("pattern tri: "), "{stdout}");
    assert!(
        lines[1].starts_with("subset tri $a.text=猫 $b.text=が: "),
        "{stdout}"
    );
    assert!(lines[2].contains("100.0%"), "{stdout}");
}

#[test]
fn table_text_output_begins_with_each_pattern_total() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("tagged.table.lingtable");
    write_table(&artifact, &catalog, &table);
    let clause = ["--where", "@document.year = 2001", "--top", "1"];

    let json = table_events(&table, &catalog, &artifact, &clause);
    assert_success(&json);
    let expected = parse_jsonl(&json.stdout)
        .iter()
        .filter(|record| record["type"] == "pattern")
        .map(|record| {
            let data = &record["data"];
            format!(
                "pattern {}: {} occurrences in {} documents",
                data["pattern"].as_str().unwrap(),
                data["occurrences"],
                data["works"]
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(expected.len(), 3);

    let text = lingrep_without_dictionary()
        .arg("table")
        .arg(&table)
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .args(clause)
        .output()
        .unwrap();
    assert_success(&text);
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert_eq!(
        stdout.lines().take(3).collect::<Vec<_>>(),
        expected,
        "{stdout}"
    );
}

fn listed_values(value: Option<&Value>) -> Vec<String> {
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let mut values = match value {
        None => Vec::new(),
        Some(Value::Array(list)) => list.iter().map(text).collect(),
        Some(scalar) => vec![text(scalar)],
    };
    values.sort();
    values.dedup();
    values
}

fn profile_artifact(directory: &TempDir, dictionary: &MiniDictionary) -> PathBuf {
    let input = directory.path().join("profile.jsonl");
    fs::write(
        &input,
        "{\"text\":\"猫が猫を見る。\",\"metadata\":{\"tags\":[\"w\"],\"year\":\"2001\"}}\n\
         {\"text\":\"\",\"metadata\":{\"tags\":\"v\",\"year\":\"2002\"}}\n\
         {\"text\":\"猫。犬。\",\"metadata\":{\"tags\":[\"x\",\"x\"],\"year\":\"2002\"}}\n\
         {\"text\":\"犬が鳥を見る。\",\"metadata\":{\"year\":\"2003\"}}\n\
         {\"text\":\"猫と犬。\",\"metadata\":{\"tags\":[],\"year\":\"2002\"}}\n\
         {\"text\":\"猫。猫。\",\"metadata\":{\"tags\":[\"w\",\"1\"],\"year\":\"2003\"}}\n\
         {\"text\":\"鳥。\",\"metadata\":{\"tags\":1,\"year\":\"2003\"}}\n",
    )
    .unwrap();
    let artifact = directory.path().join("profile.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert_success(&built);
    artifact
}

#[test]
fn table_entry_by_metadata_equals_summarize_by_metadata_of_a_catalog_of_that_entry() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = profile_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("profile.table.lingtable");
    write_table(&artifact, &catalog, &table);

    for (pattern, keys, restricted) in [
        (
            "word",
            &[
                r#"{"text":"猫"}"#,
                r#"{ "text" : "猫" }"#,
                r#"{"kind":"key","fields":[{"kind":"scalar","name":"text","value":"猫"}]}"#,
            ][..],
            "key: [text]\npattern word := [text=猫].\n",
        ),
        (
            "pair",
            &["猫。", r#"{"kind":"surface","value":"猫。"}"#][..],
            "pattern pair := [text=猫] [text=。].\n",
        ),
    ] {
        let key = keys[0];
        let restricted_catalog = directory.path().join(format!("{pattern}.lx"));
        fs::write(&restricted_catalog, restricted).unwrap();
        let summarize = |extra: &[&str]| {
            let output = lingrep_without_dictionary()
                .args(["--json", "summarize", "--patterns"])
                .arg(&restricted_catalog)
                .arg("--corpus")
                .arg(&artifact)
                .args(extra)
                .output()
                .unwrap();
            assert_success(&output);
            parse_jsonl(&output.stdout)
        };
        for by in ["@document.tags", "@document.year"] {
            for clause in [
                None,
                Some("@document.year >= 2002"),
                Some("@document.year = 1999"),
            ] {
                let scope = clause
                    .iter()
                    .flat_map(|clause| ["--where", *clause])
                    .collect::<Vec<_>>();
                let entry = format!("{pattern}={key}");
                let mut extra = vec!["--entry", entry.as_str(), "--by-metadata", by];
                extra.extend(&scope);
                let output = table_events(&table, &catalog, &artifact, &extra);
                assert_success(&output);
                let records = parse_jsonl(&output.stdout);
                for record in &records {
                    serde_json::from_value::<lingrep::protocol::table::TableEnvelope>(
                        record.clone(),
                    )
                    .unwrap();
                }
                assert!(
                    records
                        .iter()
                        .all(|record| record["type"] != "pattern" && record["type"] != "row"),
                    "{pattern} {by} {clause:?}"
                );
                let published = records
                    .iter()
                    .filter(|record| record["type"] == "metadata_value")
                    .map(|record| record["data"].clone())
                    .collect::<Vec<_>>();
                for other in &keys[1..] {
                    let entry = format!("{pattern}={other}");
                    let mut extra = vec!["--entry", entry.as_str(), "--by-metadata", by];
                    extra.extend(&scope);
                    let output = table_events(&table, &catalog, &artifact, &extra);
                    assert_success(&output);
                    let selected = parse_jsonl(&output.stdout)
                        .into_iter()
                        .filter(|record| record["type"] == "metadata_value")
                        .map(|record| record["data"].clone())
                        .collect::<Vec<_>>();
                    assert_eq!(selected, published, "{entry} {by} {clause:?}");
                }

                let mut by_document = vec!["--by-document", "--source-metadata", by];
                by_document.extend(&scope);
                let by_document = summarize(&by_document);
                let field = by.strip_prefix("@document.").unwrap();
                let mut works = BTreeMap::<Option<String>, u64>::new();
                for record in by_document
                    .iter()
                    .filter(|record| record["type"] == "document")
                {
                    let data = &record["data"];
                    let matched = summary_events(&by_document)
                        .iter()
                        .any(|summary| summary["data"]["document"] == data["document"]);
                    if !matched {
                        continue;
                    }
                    let values = listed_values(data["source_metadata"]["document"].get(field));
                    if values.is_empty() {
                        *works.entry(None).or_default() += 1;
                    }
                    for value in values {
                        *works.entry(Some(value)).or_default() += 1;
                    }
                }

                let mut by_metadata = vec!["--by-metadata", by];
                by_metadata.extend(&scope);
                let expected = summarize(&by_metadata)
                    .into_iter()
                    .filter(|record| record["type"] == "metadata_value")
                    .map(|record| {
                        let data =
                            serde_json::from_value::<MetadataValueData>(record["data"].clone())
                                .unwrap();
                        let [count] = &data.patterns[..] else {
                            panic!("one pattern: {data:?}");
                        };
                        assert_eq!(count.pattern, pattern);
                        let group = if key.starts_with('{') {
                            serde_json::json!({
                                "kind": "key",
                                "fields": [{"kind": "scalar", "name": "text", "value": "猫"}],
                            })
                        } else {
                            serde_json::json!({"kind": "surface", "value": key})
                        };
                        serde_json::json!({
                            "key": data.key,
                            "value": data.value,
                            "documents_admitted": data.documents_admitted,
                            "sentences_admitted": data.sentences_admitted,
                            "tokens_admitted": data.tokens_admitted,
                            "entry": {
                                "pattern": pattern,
                                "group": group,
                                "count": count.matches,
                                "works": works.get(&data.value).copied().unwrap_or(0),
                            },
                        })
                    })
                    .collect::<Vec<_>>();
                assert_eq!(published, expected, "{pattern} {by} {clause:?}");
                if clause == Some("@document.year = 1999") {
                    assert!(expected.is_empty());
                } else {
                    assert!(
                        expected
                            .iter()
                            .any(|record| record["entry"]["count"].as_u64() > Some(0)),
                        "{pattern} {by} {clause:?} counts a match"
                    );
                }
                if by == "@document.tags" && clause != Some("@document.year = 1999") {
                    let values = expected
                        .iter()
                        .map(|record| record["value"].as_str())
                        .collect::<Vec<_>>();
                    assert_eq!(
                        values,
                        [Some("w"), Some("x"), Some("1"), None],
                        "{clause:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn table_entry_rejects_an_unknown_pattern_or_key_and_incomplete_requests() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("tagged.table.lingtable");
    write_table(&artifact, &catalog, &table);
    let by = ["--by-metadata", "@document.year"];
    for (case, extra, diagnostic) in [
        (
            "unknown pattern",
            &["--entry", "nope=猫", by[0], by[1]][..],
            "nope",
        ),
        (
            "unknown key",
            &["--entry", r#"word={"text":"象"}"#, by[0], by[1]][..],
            "象",
        ),
        (
            "key not printed as ling table prints it",
            &["--entry", "word=猫", by[0], by[1]][..],
            "猫",
        ),
        (
            "a JSON object with kind that is not a group",
            &["--entry", r#"word={"kind":"nope"}"#, by[0], by[1]][..],
            "group",
        ),
        (
            "no key",
            &["--entry", "word", by[0], by[1]][..],
            "PATTERN=KEY",
        ),
        (
            "no --by-metadata",
            &["--entry", "cat=猫"][..],
            "--by-metadata",
        ),
        ("no --entry", &by[..], "--entry"),
        (
            "not a document key",
            &["--entry", "cat=猫", "--by-metadata", "@sentence.year"][..],
            "@document.NAME",
        ),
        (
            "with --top",
            &["--entry", "cat=猫", by[0], by[1], "--top", "1"][..],
            "--entry",
        ),
    ] {
        let output = table_events(&table, &catalog, &artifact, extra);
        assert_eq!(output.status.code(), Some(2), "{case}");
        assert!(output.stdout.is_empty(), "{case}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(diagnostic), "{case}: {stderr}");
    }
    let text = lingrep_without_dictionary()
        .arg("table")
        .arg(&table)
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .args(["--entry", "cat=猫", by[0], by[1]])
        .output()
        .unwrap();
    assert_eq!(text.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&text.stderr).contains("--json"));
}

#[test]
fn table_entry_selects_by_group_where_the_row_text_is_ambiguous() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("shared.lx");
    fs::write(
        &catalog,
        "output_name: \"shared\"\npattern cat := [text=猫].\n\n\
         output_name: \"shared\"\nlexicon cats by [text] := {\"猫\"}.\n",
    )
    .unwrap();
    let table = directory.path().join("shared.lingtable");
    write_table(&artifact, &catalog, &table);
    let by = ["--by-metadata", "@document.year"];

    let text = table_events(
        &table,
        &catalog,
        &artifact,
        &["--entry", "shared=猫", by[0], by[1]],
    );
    assert_eq!(text.status.code(), Some(2));
    assert!(text.stdout.is_empty());
    assert!(String::from_utf8_lossy(&text.stderr).contains("more than one entry"));

    for kind in ["surface", "term"] {
        let entry = format!(r#"shared={{"kind":"{kind}","value":"猫"}}"#);
        let output = table_events(
            &table,
            &catalog,
            &artifact,
            &["--entry", &entry, by[0], by[1]],
        );
        assert_success(&output);
        let records = parse_jsonl(&output.stdout);
        let groups = records
            .iter()
            .filter(|record| record["type"] == "metadata_value")
            .map(|record| record["data"]["entry"]["group"].clone())
            .collect::<Vec<_>>();
        assert!(!groups.is_empty(), "{kind}");
        assert!(
            groups
                .iter()
                .all(|group| *group == serde_json::json!({"kind": kind, "value": "猫"})),
            "{kind}: {groups:?}"
        );
    }
}

#[test]
fn table_rejects_a_table_for_another_catalog_or_artifact() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("tagged.table.lingtable");
    write_table(&artifact, &catalog, &table);

    let other_catalog = directory.path().join("other.lx");
    fs::write(&other_catalog, "cat := [text=猫].\n").unwrap();
    let other_input = directory.path().join("other.jsonl");
    fs::write(&other_input, "{\"text\":\"猫。\"}\n").unwrap();
    let other_artifact = directory.path().join("other.lingcorpus");
    let built = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&other_artifact)
        .arg(&other_input)
        .output()
        .unwrap();
    assert_success(&built);
    for (field, catalog, artifact) in [
        ("catalog fingerprint", &other_catalog, &artifact),
        ("analysis identity", &catalog, &other_artifact),
    ] {
        let output = table_events(&table, catalog, artifact, &[]);
        assert!(!output.status.success(), "{field}");
        assert!(output.stdout.is_empty(), "{field}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(field), "{field}: {stderr}");
    }
}

#[test]
fn write_table_and_table_reject_what_a_per_document_table_cannot_answer() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let table = directory.path().join("t.lingtable");
    for (case, extra) in [
        ("with --where", &["--where", "@document.year = 2001"][..]),
        ("with --sample", &["--sample", "0.5"][..]),
        ("with --by-document", &["--by-document"][..]),
    ] {
        let output = lingrep_without_dictionary()
            .args([
                "--json",
                "summarize",
                "--pattern",
                "cat := [text=猫].",
                "--corpus",
            ])
            .arg(&artifact)
            .arg("--write-table")
            .arg(&table)
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{case}");
        assert!(!table.exists(), "{case}");
    }
    let catalog = directory.path().join("cat.lx");
    fs::write(&catalog, "cat := [text=猫].\n").unwrap();
    write_table(&artifact, &catalog, &table);
    let again = lingrep_without_dictionary()
        .args(["--json", "summarize", "--patterns"])
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .arg("--write-table")
        .arg(&table)
        .output()
        .unwrap();
    assert!(!again.status.success(), "an existing table is replaced");
    let output = table_events(
        &table,
        &catalog,
        &artifact,
        &["--where", "@section = methods"],
    );
    assert_eq!(output.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn write_table_spills_beside_a_relative_destination_without_system_temp() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let output_dir = directory.path().join("output");
    fs::create_dir(&output_dir).unwrap();
    let output = lingrep_without_dictionary()
        .current_dir(&output_dir)
        .env("TMPDIR", directory.path().join("missing-temp"))
        .env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", "1")
        .args(["summarize", "--patterns"])
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .args(["--write-table", "t.lingtable"])
        .output()
        .unwrap();
    assert_success(&output);
    let table = output_dir.join("t.lingtable");
    assert!(table.join("header.json").is_file());
    let resident = directory.path().join("resident.lingtable");
    write_table(&artifact, &catalog, &resident);
    for file in fs::read_dir(&resident).unwrap() {
        let file = file.unwrap();
        assert_eq!(
            fs::read(file.path()).unwrap(),
            fs::read(table.join(file.file_name())).unwrap(),
            "{:?}",
            file.file_name(),
        );
    }
    assert_eq!(fs::read_dir(output_dir).unwrap().count(), 1);
}

#[cfg(unix)]
fn write_table_under_open_file_limit(
    soft: u64,
    hard: u64,
) -> (std::process::Output, Option<BTreeMap<String, Vec<u8>>>) {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("t.lingtable");
    let mut command = crate::support::lingrep_with_open_file_limits(soft, hard);
    command
        .args(["summarize", "--workers", "8", "--patterns"])
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .arg("--write-table")
        .arg(&table);
    let output = command.output().unwrap();
    let files = table.exists().then(|| {
        fs::read_dir(&table)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, fs::read(&path).unwrap())
            })
            .collect()
    });
    (output, files)
}

#[cfg(unix)]
#[test]
fn write_table_narrows_its_spill_layout_under_a_low_hard_limit() {
    let (output, table) = write_table_under_open_file_limit(64, 64);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_success(&output);
    assert!(
        stderr.contains("warning[open_file_limit]") && stderr.contains("limit is 64"),
        "{stderr}"
    );
    let (unlimited, expected) = write_table_under_open_file_limit(4096, 4096);
    assert_success(&unlimited);
    assert!(expected.as_ref().is_some_and(|files| !files.is_empty()));
    assert!(
        !String::from_utf8_lossy(&unlimited.stderr).contains("open_file_limit"),
        "no warning at a sufficient limit"
    );
    assert_eq!(table, expected);
}

#[cfg(unix)]
#[test]
fn write_table_fails_before_opening_files_below_its_narrowest_layout() {
    let (output, table) = write_table_under_open_file_limit(24, 24);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("summarize needs at least 24 more open files")
            && stderr.contains("the open-file limit is 24"),
        "{stderr}"
    );
    assert!(table.is_none(), "no table is published");
}

#[cfg(unix)]
#[test]
fn write_table_raises_a_low_soft_open_file_limit_to_the_hard_limit() {
    let (output, table) = write_table_under_open_file_limit(64, 4096);
    assert_success(&output);
    assert!(table.is_some());
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("open_file_limit"),
        "no warning after the raise"
    );
}

#[cfg(unix)]
fn inherited_open_file_limits() -> (libc::rlim_t, libc::rlim_t) {
    use nix::sys::resource::{Resource, getrlimit};

    getrlimit(Resource::RLIMIT_NOFILE).unwrap()
}

#[cfg(unix)]
#[test]
fn a_wrapper_starts_under_the_fixed_macos_open_file_limit() {
    use crate::support::OPEN_FILE_LIMIT;

    let output = crate::support::under_open_file_limit("sh")
        .args(["-c", "ulimit -Sn; ulimit -Hn"])
        .output()
        .unwrap();
    assert_success(&output);
    let (inherited_soft, inherited_hard) = inherited_open_file_limits();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "{}\n{}\n",
            inherited_soft.min(OPEN_FILE_LIMIT),
            inherited_hard.min(OPEN_FILE_LIMIT)
        )
    );
}

#[cfg(target_os = "linux")]
#[test]
fn ling_starts_under_the_fixed_macos_open_file_limit_unless_opted_out() {
    use std::process::Stdio;

    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern any := [].\n").unwrap();
    let hard_open_files = |mut command: std::process::Command| {
        let mut child = command
            .args(["summarize", "--patterns"])
            .arg(&patterns)
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let proc = PathBuf::from(format!("/proc/{}", child.id()));
        let binary = crate::support::lingrep_binary_path()
            .canonicalize()
            .unwrap();
        let started = std::time::Instant::now();
        while fs::read_link(proc.join("exe")).ok().as_ref() != Some(&binary) {
            assert!(
                child.try_wait().unwrap().is_none(),
                "ling exited before starting"
            );
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let limits = fs::read_to_string(proc.join("limits")).unwrap();
        drop(child.stdin.take());
        child.wait().unwrap();
        let open_files = limits
            .lines()
            .find(|line| line.starts_with("Max open files"))
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>();
        open_files[4].to_owned()
    };
    let (_, inherited_hard) = inherited_open_file_limits();
    assert_eq!(
        hard_open_files(lingrep_std()),
        inherited_hard
            .min(crate::support::OPEN_FILE_LIMIT)
            .to_string()
    );
    assert_eq!(
        hard_open_files(crate::support::without_open_file_limit::lingrep_std()),
        if inherited_hard == libc::RLIM_INFINITY {
            "unlimited".to_owned()
        } else {
            inherited_hard.to_string()
        }
    );
}

#[cfg(all(unix, debug_assertions))]
#[test]
fn a_signal_while_a_table_is_written_publishes_nothing() {
    use std::process::Stdio;

    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let tables = directory.path().join("tables");
    fs::create_dir(&tables).unwrap();
    let table = tables.join("t.lingtable");
    let entries = || fs::read_dir(&tables).unwrap().count();
    for (phase, signal, code) in [
        ("ranking", libc::SIGINT, 130),
        ("ranking", libc::SIGTERM, 143),
        ("transpose", libc::SIGINT, 130),
        ("transpose", libc::SIGTERM, 143),
    ] {
        let case = format!("signal {signal} during {phase}");
        let child = lingrep_std()
            .args(["--json", "summarize", "--patterns"])
            .arg(&catalog)
            .arg("--corpus")
            .arg(&artifact)
            .arg("--write-table")
            .arg(&table)
            .env("LINGREP_TEST_PAUSE_COUNT_TABLE", phase)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while entries() == 0 {
            assert!(std::time::Instant::now() < deadline, "{case}: no staging");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let _ = crate::support::signal_child(&child, signal);
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{case}");
        assert!(
            output.stderr.is_empty(),
            "{case}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            parse_jsonl(&output.stdout)
                .iter()
                .all(|record| record["type"] != "complete"),
            "{case}"
        );
        assert_eq!(entries(), 0, "{case}: a table or staging directory remains");
    }
}

#[test]
fn table_rejects_a_corrupt_row_before_publishing_human_output() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = tagged_artifact(&directory, &dictionary);
    let catalog = directory.path().join("table.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let table = directory.path().join("tagged.table.lingtable");
    write_table(&artifact, &catalog, &table);
    let ranked = fs::read(table.join("ranked_entries.u32")).unwrap();
    let last = u32::from_le_bytes(ranked[ranked.len() - 4..].try_into().unwrap()) as usize;
    let offsets = fs::read(table.join("entry_key_offsets.u64")).unwrap();
    let start = u64::from_le_bytes(offsets[last * 8..last * 8 + 8].try_into().unwrap()) as usize;
    let mut keys = fs::read(table.join("entry_keys.u32")).unwrap();
    keys[start * 4..start * 4 + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(table.join("entry_keys.u32"), keys).unwrap();
    let output = lingrep_without_dictionary()
        .arg("table")
        .arg(&table)
        .arg("--patterns")
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .args(["--top", "all"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("entry key does not match its schema"),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn write_table_rejects_unusable_destinations_before_opening_the_corpus() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = directory.path().join("patterns.lx");
    fs::write(&catalog, TABLE_CATALOG).unwrap();
    let existing = directory.path().join("existing");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("keep"), b"untouched").unwrap();
    let parent_file = directory.path().join("parent-file");
    fs::write(&parent_file, b"untouched").unwrap();
    let dangling = directory.path().join("dangling");
    std::os::unix::fs::symlink("absent", &dangling).unwrap();
    for (destination, code) in [
        (existing.clone(), "destination_exists"),
        (dangling, "destination_exists"),
        (directory.path().join("missing-parent/table"), "io"),
        (parent_file.join("table"), "io"),
    ] {
        let output = lingrep_without_dictionary()
            .args(["--json", "summarize", "--patterns"])
            .arg(&catalog)
            .arg("--corpus")
            .arg(directory.path().join("missing-corpus"))
            .arg("--write-table")
            .arg(&destination)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let diagnostics = parse_jsonl(&output.stderr);
        assert_eq!(
            diagnostics[0]["data"]["code"], code,
            "{destination:?}: {output:?}"
        );
        assert!(
            diagnostics[0]["data"]["message"]
                .as_str()
                .unwrap()
                .contains(&destination.display().to_string())
        );
    }
    assert_eq!(fs::read(existing.join("keep")).unwrap(), b"untouched");
    assert_eq!(fs::read(parent_file).unwrap(), b"untouched");
}

#[test]
fn pattern_metadata_section_groups_sum_members_without_deduplicating_cross_pattern_hits() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let artifact = sectioned_artifact(&directory, &dictionary);
    let catalog = directory.path().join("metadata.lx");
    fs::write(
        &catalog,
        r#"aspect: "perfect"
class: "animal"
output_name: "b"
note: "first"
pattern first := [text=猫].
aspect: "perfect"
class: "animal"
pattern a := [text=猫].
aspect: "perfect"
class: "animal"
output_name: "b"
note: "second"
pattern second := [text=犬].
aspect: "progressive"
class: "animal"
pattern c := [text=犬].
pattern missing := [text=鳥].
aspect: 42
pattern numeric := [text=鳥].
"#,
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let output = lingrep_without_dictionary()
            .args(["--json", "summarize", "--by-section", "--corpus"])
            .arg(&artifact)
            .arg("--patterns")
            .arg(&catalog)
            .args(extra)
            .output()
            .unwrap();
        assert_success(&output);
        validate_query_jsonl(&output.stdout).unwrap();
        parse_jsonl(&output.stdout)
            .into_iter()
            .filter(|record| record["type"] == "section")
            .map(|record| record["data"].clone())
            .collect::<Vec<_>>()
    };
    let original = run(&[]);
    let grouped = run(&["--group-patterns-by", "aspect"]);
    assert_eq!(original.len(), grouped.len());
    for (original, grouped) in original.iter().zip(&grouped) {
        assert_eq!(original["label"], grouped["label"]);
        assert_eq!(
            original["sentences_admitted"],
            grouped["sentences_admitted"]
        );
        assert!(grouped["patterns"].as_array().unwrap().is_empty());
        let projection = &grouped["pattern_metadata"];
        assert_eq!(projection["omitted_patterns"], 2);
        for group in projection["groups"].as_array().unwrap() {
            let members = group["patterns"].as_array().unwrap();
            let counted = original["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| members.contains(&row["pattern"]))
                .collect::<Vec<_>>();
            assert_eq!(
                group["matches"].as_u64().unwrap(),
                counted
                    .iter()
                    .map(|row| row["matches"].as_u64().unwrap())
                    .sum::<u64>()
            );
            assert_eq!(
                group["pattern_sentences"].as_u64().unwrap(),
                counted
                    .iter()
                    .map(|row| row["sentences_matched"].as_u64().unwrap())
                    .sum::<u64>()
            );
        }
    }
    let combined = run(&[
        "--pattern-filter",
        "aspect=perfect",
        "--group-patterns-by",
        "class",
    ]);
    assert!(!combined.is_empty());
    for section in combined {
        let groups = section["pattern_metadata"]["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["value"], "animal");
        assert_eq!(groups[0]["patterns"], serde_json::json!(["a", "b"]));
    }
    let filtered = run(&["--pattern-filter", "aspect=perfect"]);
    for section in filtered {
        assert_eq!(section["pattern_metadata"]["omitted_patterns"], 3);
        assert_eq!(
            section["patterns"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["pattern"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
    }
    let empty = run(&["--pattern-filter", "aspect=absent"]);
    assert!(
        empty
            .iter()
            .all(|section| section["patterns"].as_array().unwrap().is_empty()
                && section["pattern_metadata"]["omitted_patterns"] == 5)
    );
    let output = lingrep_without_dictionary()
        .args(["--json", "summarize", "--by-section", "--corpus"])
        .arg(&artifact)
        .arg("--patterns")
        .arg(&catalog)
        .args([
            "--group-patterns-by",
            "aspect",
            "--where",
            "@section = methods & @section = results",
        ])
        .output()
        .unwrap();
    assert_success(&output);
    let records = parse_jsonl(&output.stdout);
    assert_eq!(records[0]["data"]["pattern_metadata"]["group_by"], "aspect");
    assert_eq!(
        records[0]["data"]["pattern_metadata"]["omitted_patterns"],
        2
    );
    assert!(!records.iter().any(|record| record["type"] == "section"));
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "summarize",
            "--by-section",
            "--grouping-coverage",
            "--pattern-filter",
            "aspect=perfect",
            "--group-patterns-by",
            "aspect",
            "--corpus",
        ])
        .arg(&artifact)
        .arg("--patterns")
        .arg(&catalog)
        .output()
        .unwrap();
    assert_success(&output);
    let records = parse_jsonl(&output.stdout);
    let coverage = records.last().unwrap()["data"]["grouping_coverage"]
        .as_array()
        .unwrap();
    assert_eq!(
        coverage
            .iter()
            .map(|entry| entry["pattern"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["b", "a"]
    );
    for entry in coverage {
        assert_eq!(entry["records_unkeyed"], 0);
        assert_eq!(entry["records_presented"], entry["records_grouped"]);
        assert!(entry["records_presented"].as_u64().unwrap() > 0);
    }
}

#[test]
fn pattern_metadata_rejects_conflicting_alias_annotations_before_opening_input() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = directory.path().join("aliases.lx");
    fs::write(&catalog, "aspect: \"perfect\"\noutput_name: \"shared\"\npattern a := [text=猫].\naspect: \"progressive\"\noutput_name: \"shared\"\npattern b := [text=犬].\n").unwrap();
    let output = lingrep_without_dictionary()
        .args([
            "--json",
            "summarize",
            "--by-section",
            "--group-patterns-by",
            "aspect",
            "--corpus",
            "missing-artifact",
            "--patterns",
        ])
        .arg(&catalog)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("differs between definitions published as") && stderr.contains("shared"),
        "{stderr}"
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn grouping_coverage_distinguishes_unkeyed_and_zero_patterns_without_changing_summary_rows() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("coverage.conllu");
    let artifact = directory.path().join("coverage.lingcorpus");
    let patterns = directory.path().join("coverage.lx");
    fs::write(&input, "# newdoc id = first\n1\tword\tword\tNOUN\t_\t_\t0\troot\t_\t_\n2\t_\t_\tPUNCT\t_\t_\t1\tpunct\t_\t_\n\n# newdoc id = second\n1\t_\t_\tPUNCT\t_\t_\t0\troot\t_\t_\n\n# newdoc id = third\n1\tother\tother\tNOUN\t_\t_\t0\troot\t_\t_\n\n").unwrap();
    fs::write(&patterns, "key: [lemma, upos]\npattern token := [].\nkey: [lemma]\npattern punctuation := [upos=PUNCT].\npattern absent := [text=never].\nkey: [term, segments(text)]\nlexicon listed by [text] := {\"word\", \"other\"}.\n").unwrap();
    let built = lingrep_without_dictionary()
        .args(["corpus", "build", "--input-format", "conllu", "--output"])
        .arg(&artifact)
        .arg(&input)
        .output()
        .unwrap();
    assert_success(&built);
    let run = |prepared: bool, coverage: bool, top: &str, scope: Option<&str>| {
        let mut command = lingrep_without_dictionary();
        command
            .args([
                "--json",
                "summarize",
                "--by-document",
                "--top",
                top,
                "--patterns",
            ])
            .arg(&patterns);
        if coverage {
            command.arg("--grouping-coverage");
        }
        if let Some(scope) = scope {
            command.args(["--where", scope]);
        }
        if prepared {
            command.arg("--corpus").arg(&artifact);
        } else {
            command.args(["--input-format", "conllu"]).arg(&input);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        validate_query_jsonl(&output.stdout).unwrap();
        parse_jsonl(&output.stdout)
    };
    let expected = serde_json::json!([
        {"pattern":"token","records_presented":4,"records_grouped":2,"records_unkeyed":2},
        {"pattern":"punctuation","records_presented":2,"records_grouped":0,"records_unkeyed":2},
        {"pattern":"absent","records_presented":0,"records_grouped":0,"records_unkeyed":0},
        {"pattern":"listed","records_presented":2,"records_grouped":2,"records_unkeyed":0}
    ]);
    for prepared in [false, true] {
        let baseline = run(prepared, false, "all", None);
        assert!(
            event(&baseline, "complete")["data"]
                .get("grouping_coverage")
                .is_none()
        );
        for top in ["all", "1"] {
            let covered = run(prepared, true, top, None);
            assert_eq!(
                event(&covered, "complete")["data"]["grouping_coverage"],
                expected
            );
            let original = run(prepared, false, top, None);
            assert_eq!(summary_events(&covered), summary_events(&original));
            let documents = covered
                .iter()
                .filter(|event| event["type"] == "document")
                .collect::<Vec<_>>();
            assert_eq!(documents.len(), 3);
            assert_eq!(
                documents[0]["data"]["grouping_coverage"][0],
                serde_json::json!({"pattern":"token","records_presented":2,"records_grouped":1,"records_unkeyed":1})
            );
            assert_eq!(documents[1]["data"]["tokens_admitted"], 1);
            assert_eq!(
                documents[1]["data"]["grouping_coverage"],
                serde_json::json!([
                    {"pattern":"token","records_presented":1,"records_grouped":0,"records_unkeyed":1},
                    {"pattern":"punctuation","records_presented":1,"records_grouped":0,"records_unkeyed":1}
                ])
            );
        }
        let scoped = run(prepared, true, "all", Some("@document.newdoc_id = second"));
        assert!(summary_events(&scoped).is_empty());
        assert_eq!(
            event(&scoped, "complete")["data"]["grouping_coverage"][0]["records_unkeyed"],
            1
        );
        let empty = run(prepared, true, "all", Some("@document.newdoc_id = missing"));
        assert_eq!(
            event(&empty, "complete")["data"]["grouping_coverage"][0]["records_presented"],
            0
        );
        assert!(!empty.iter().any(|event| event["type"] == "document"));
    }
}

#[test]
fn grouping_coverage_counts_post_policy_records_and_rejects_incomplete_runs() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("coverage.conllu");
    fs::write(&input, "1\tword\tword\tNOUN\t_\t_\t0\troot\t_\t_\n\n").unwrap();
    let policy = "pattern first := [].\npattern second := [].\npolicy\nresolve all rank: [longest, start, end, pattern].\nend\n";
    let patterns = directory.path().join("policy.lx");
    let run = |source: &str, extra: &[&str]| {
        fs::write(&patterns, source).unwrap();
        lingrep_without_dictionary()
            .env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", "1")
            .args([
                "--json",
                "summarize",
                "--input-format",
                "conllu",
                "--grouping-coverage",
                "--by-document",
                "--patterns",
            ])
            .arg(&patterns)
            .args(extra)
            .arg(&input)
            .output()
            .unwrap()
    };
    let output = run(policy, &[]);
    assert_success(&output);
    let events = parse_jsonl(&output.stdout);
    let complete = &event(&events, "complete")["data"];
    assert_eq!(complete["counters"]["matches_found"], 2);
    assert_eq!(
        complete["grouping_coverage"],
        serde_json::json!([
            {"pattern":"first","records_presented":1,"records_grouped":1,"records_unkeyed":0},
            {"pattern":"second","records_presented":0,"records_grouped":0,"records_unkeyed":0}
        ])
    );
    let empty = run("pattern absent := [text=never].", &[]);
    assert_success(&empty);
    let events = parse_jsonl(&empty.stdout);
    assert_eq!(
        event(&events, "document")["data"]["grouping_coverage"],
        serde_json::json!([])
    );
    fs::write(
        &input,
        "1\tword\tword\tNOUN\t_\t_\t0\troot\t_\t_\n2\t_\t_\tPUNCT\t_\t_\t1\tpunct\t_\t_\n\n",
    )
    .unwrap();
    for extra in [
        vec!["--max-temp-bytes", "1"],
        vec!["--max-sentence-tokens", "1"],
    ] {
        let output = run(policy, &extra);
        assert!(!output.status.success());
        assert!(
            !parse_jsonl(&output.stdout)
                .iter()
                .any(|event| event["type"] == "complete")
        );
    }
    let output = lingrep_without_dictionary()
        .args([
            "summarize",
            "--input-format",
            "conllu",
            "--grouping-coverage",
            "--pattern",
            "p := [].",
        ])
        .arg(&input)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--grouping-coverage requires --json")
    );
}

#[test]
fn bunsetsu_ids_and_summary_surfaces_survive_preparation() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("spans.conllu");
    let patterns = directory.path().join("spans.lx");
    let corpus = directory.path().join("corpus");
    fs::write(&input, "1\t猫\t猫\tNOUN\t_\t_\t3\tnsubj\t_\tBunsetuBILabel=B\n2\tが\tが\tADP\t_\t_\t1\tcase\t_\tBunsetuBILabel=I\n3\t寝る\t寝る\tVERB\t_\t_\t0\troot\t_\tBunsetuBILabel=B\n\n").unwrap();
    fs::write(
        &patterns,
        "pattern word := [].\npattern boundary := [text=が] [text=寝る].\n",
    )
    .unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&corpus)
            .arg(&input)
            .output()
            .unwrap(),
    );
    for prepared in [false, true] {
        let run = |args: &[&str]| {
            let mut command = lingrep_without_dictionary();
            command
                .arg("--json")
                .args(args)
                .arg("--patterns")
                .arg(&patterns);
            if prepared {
                command.arg("--corpus").arg(&corpus);
            } else {
                command.args(["--input-format", "conllu"]).arg(&input);
            }
            let output = command.output().unwrap();
            assert_success(&output);
            validate_query_jsonl(&output.stdout).unwrap();
            parse_jsonl(&output.stdout)
        };
        let matches = run(&["matches", "--evidence"]);
        let records = matches
            .iter()
            .filter(|record| record["type"] == "match")
            .map(|record| &record["data"])
            .collect::<Vec<_>>();
        assert_eq!(records.len(), 4);
        assert_eq!(
            records[0]["evidence"]["spans"],
            serde_json::json!([
                {"kind":"bunsetsu","start":0,"end":2,"head":0,"label":null,"governor":1},
                {"kind":"bunsetsu","start":2,"end":3,"head":2,"label":null,"governor":null}
            ])
        );
        assert_eq!(records[0]["span_ids"], serde_json::json!([0]));
        assert_eq!(records[1]["span_ids"], serde_json::json!([0]));
        assert!(records[2].get("span_ids").is_none());
        assert_eq!(records[3]["span_ids"], serde_json::json!([1]));
        let summary = run(&["summarize", "--by-span", "bunsetsu"]);
        assert_eq!(event(&summary, "run")["data"]["by_span"], "bunsetsu");
        let rows = summary_events(&summary);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["data"]["group"]["value"], "猫 が");
        assert_eq!(rows[0]["data"]["count"], 2);
        assert_eq!(rows[1]["data"]["group"]["value"], "寝る");
    }
}

#[test]
fn a_span_kind_no_sentence_carries_is_reported_on_both_paths() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("spans.conllu");
    let corpus = directory.path().join("corpus");
    fs::write(&input, "1\t猫\t猫\tNOUN\t_\t_\t3\tnsubj\t_\tBunsetuBILabel=B\n2\tが\tが\tADP\t_\t_\t1\tcase\t_\tBunsetuBILabel=I\n3\t寝る\t寝る\tVERB\t_\t_\t0\troot\t_\tBunsetuBILabel=B\n\n").unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&corpus)
            .arg(&input)
            .output()
            .unwrap(),
    );
    let whole = |kind: &str| format!("pattern noun := (?<n> [upos=NOUN]) where span({kind}, $n).");
    for prepared in [false, true] {
        let run = |args: &[&str]| {
            let mut command = lingrep_without_dictionary();
            command.arg("--json").args(args);
            if prepared {
                command.arg("--corpus").arg(&corpus);
            } else {
                command.args(["--input-format", "conllu"]).arg(&input);
            }
            let output = command.output().unwrap();
            assert_success(&output);
            let warnings = parse_jsonl(&output.stderr)
                .into_iter()
                .map(|record| {
                    assert_eq!(record["data"]["severity"], "warning");
                    (
                        record["data"]["code"].as_str().unwrap().to_owned(),
                        record["data"]["message"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>();
            (parse_jsonl(&output.stdout), warnings)
        };
        let unavailable =
            |message: &str| vec![("span_kind_unavailable".to_owned(), message.to_owned())];

        let (events, warnings) = run(&[
            "summarize",
            "--by-span",
            "nosuch",
            "--pattern",
            "pattern word := [].",
        ]);
        assert!(summary_events(&events).is_empty());
        assert_eq!(
            event(&events, "complete")["data"]["counters"]["records_unkeyed"],
            3
        );
        assert_eq!(
            warnings,
            unavailable(
                "`--by-span nosuch`: no sentence of this run carries a `nosuch` span, so every \
                 record is unkeyed"
            )
        );
        let (events, warnings) = run(&[
            "summarize",
            "--by-span",
            "bunsetsu",
            "--pattern",
            "pattern word := [].",
        ]);
        assert_eq!(summary_events(&events).len(), 2);
        assert_eq!(warnings, []);

        for command in ["matches", "summarize"] {
            let (events, warnings) = run(&[command, "--pattern", &whole("nosuch")]);
            assert!(
                events
                    .iter()
                    .all(|record| record["type"] != "match" && record["type"] != "summary")
            );
            assert_eq!(
                warnings,
                unavailable(
                    "no sentence of this run carries a `nosuch` span, so nothing matches the \
                     span constraints of `noun`"
                ),
                "{command}"
            );
            let (events, warnings) = run(&[command, "--pattern", &whole("bunsetsu")]);
            assert!(
                events
                    .iter()
                    .any(|record| record["type"] == "match" || record["type"] == "summary")
            );
            assert_eq!(warnings, [], "{command}");
        }
    }
}

#[test]
fn text_summary_states_how_many_records_had_no_key() {
    let directory = TempDir::new().unwrap();
    let corpus = directory.path().join("flat.conllu");
    fs::write(&corpus, "1\ta\ta\tX\t_\t_\t_\t_\t_\t_\n\n").unwrap();
    let output = lingrep()
        .args([
            "summarize",
            "--pattern",
            "key: [$height]\npattern p := ^ []+ $ measure max(tree(word).nodes.depth) as $height.",
        ])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("full coverage; 0 records, 1 without a key;"),
        "{stdout}"
    );
}

#[test]
fn by_window_counts_whole_sentences_and_emits_only_counts() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("windows.conllu");
    let corpus = temp.path().join("windows.lingcorpus");
    let documents: &[&[&[&str]]] = &[
        &[
            &["NOUN", "VERB"],
            &["VERB", "NOUN", "NOUN", "VERB", "VERB"],
            &["VERB"],
            &["NOUN"],
        ],
        &[&["VERB", "VERB"]],
    ];
    let mut source = String::new();
    let mut expected = BTreeMap::<(u64, u64), (u64, u64, u64)>::new();
    for (doc, sentences) in documents.iter().enumerate() {
        source.push_str("# newdoc id = private-doc\n");
        let mut start = 0;
        for sentence in *sentences {
            let totals = expected.entry((doc as u64, start / 3)).or_default();
            totals.0 += 1;
            totals.1 += sentence.len() as u64;
            start += sentence.len() as u64;
            for (index, pos) in sentence.iter().enumerate() {
                source.push_str(&format!(
                    "{}\tPRIVATE_SURFACE\tPRIVATE_LEMMA\t{pos}\t_\t_\t0\troot\t_\t_\n",
                    index + 1
                ));
                totals.2 += u64::from(*pos == "NOUN");
            }
            source.push('\n');
        }
    }
    fs::write(&input, source).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&corpus)
        .arg(&input)
        .assert()
        .success();

    let output = lingrep()
        .args([
            "--json",
            "summarize",
            "--by-window",
            "3",
            "--workers",
            "2",
            "--batch-sentences",
            "2",
            "--pattern",
            "key: [surface]\npattern noun := [upos=NOUN].",
            "--corpus",
        ])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert!(!stdout.contains("PRIVATE_"));
    assert!(!stdout.contains("private-doc"));
    let rows = parse_jsonl(&output.stdout);
    assert_eq!(rows[0]["schema"], "lingrep.window-counts/v1");
    assert_eq!(rows[0]["data"]["patterns"], serde_json::json!(["noun"]));
    assert_eq!(rows.last().unwrap()["type"], "complete");
    assert_eq!(rows.last().unwrap()["data"]["windows"], expected.len());
    let actual = rows
        .iter()
        .filter(|row| row["type"] == "window")
        .map(|row| {
            let data = &row["data"];
            assert_eq!(data.as_object().unwrap().len(), 5);
            (
                (
                    data["document_ordinal"].as_u64().unwrap(),
                    data["window_ordinal"].as_u64().unwrap(),
                ),
                (
                    data["sentences"].as_u64().unwrap(),
                    data["tokens"].as_u64().unwrap(),
                    data["counts"]["noun"].as_u64().unwrap_or(0),
                ),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(actual, expected.into_iter().collect::<Vec<_>>());

    let oversized = lingrep()
        .args([
            "--json",
            "summarize",
            "--by-window",
            "3",
            "--max-tokenized-bytes",
            "1",
            "--pattern",
            "[upos=NOUN].",
            "--corpus",
        ])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_eq!(oversized.status.code(), Some(1));
    let incomplete = parse_jsonl(&oversized.stdout);
    assert_eq!(incomplete.len(), 1);
    assert_eq!(incomplete[0]["type"], "run");

    for (args, message) in [
        (
            vec!["summarize", "--by-window", "3"],
            "--by-window requires --json",
        ),
        (
            vec!["--json", "summarize", "--by-window", "0"],
            "invalid value",
        ),
        (
            vec!["--json", "summarize", "--by-window", "3", "--sample", "0.5"],
            "cannot be used with",
        ),
    ] {
        let rejected = lingrep()
            .args(args)
            .args(["--pattern", "[].", "--corpus"])
            .arg(&corpus)
            .output()
            .unwrap();
        assert_eq!(rejected.status.code(), Some(2));
        let error = String::from_utf8_lossy(&rejected.stderr);
        assert!(error.contains(message), "{error}");
    }
}

#[test]
fn prepared_sentence_exclusions_apply_to_matches_summaries_and_windows() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("review.conllu");
    let corpus = temp.path().join("review.lingcorpus");
    let exclusions = temp.path().join("exclude.json");
    fs::write(
        &input,
        "1\tkeep\tkeep\tNOUN\t_\t_\t0\troot\t_\t_\n\n\
         1\tdrop\tdrop\tNOUN\t_\t_\t0\troot\t_\t_\n\n\
         1\tkeep\tkeep\tNOUN\t_\t_\t0\troot\t_\t_\n",
    )
    .unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&corpus)
        .arg(input)
        .assert()
        .success();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(corpus.join("manifest.json")).unwrap()).unwrap();
    fs::write(
        &exclusions,
        serde_json::json!({
            "analysis_identity": manifest["analysis_identity"],
            "sentence_ordinals": [1]
        })
        .to_string(),
    )
    .unwrap();

    let query = |command: &str, pattern: &str, options: &[&str], excluded| {
        let mut run = lingrep();
        run.args(["--json", command, "--pattern", pattern, "--corpus"])
            .arg(&corpus)
            .args(options);
        if excluded {
            run.arg("--exclude-sentences").arg(&exclusions);
        }
        let output = run.output().unwrap();
        assert_success(&output);
        parse_jsonl(&output.stdout)
    };
    let all = "pattern noun := [upos=NOUN].";
    let guarded = "pattern noun := [upos=NOUN & text!=drop].";
    let summaries = |rows: Vec<serde_json::Value>| {
        rows.into_iter()
            .filter(|row| row["type"] == "summary")
            .map(|row| row["data"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        summaries(query("summarize", all, &[], true)),
        summaries(query("summarize", guarded, &[], false)),
    );
    let matches = query("matches", all, &[], true);
    assert_eq!(
        matches
            .iter()
            .filter(|row| row["type"] == "match")
            .map(|row| row["data"]["corpus_sentence_ordinal"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [0, 2],
    );
    let windows = query("summarize", all, &["--by-window", "2"], true);
    assert_eq!(windows.len(), 3);
    assert_eq!(
        windows[0]["data"]["sentence_exclusions"]["listed_sentences"],
        1
    );
    assert_eq!(windows[1]["data"]["sentences"], 2);
    assert_eq!(windows[1]["data"]["tokens"], 2);
    assert_eq!(windows[1]["data"]["counts"]["noun"], 2);

    fs::write(
        &exclusions,
        r#"{"analysis_identity":"wrong","sentence_ordinals":[1]}"#,
    )
    .unwrap();
    let wrong = lingrep()
        .args(["summarize", "--pattern", all, "--exclude-sentences"])
        .arg(&exclusions)
        .arg("--corpus")
        .arg(&corpus)
        .output()
        .unwrap();
    assert_eq!(wrong.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("analysis identity"));
}

#[test]
fn by_window_can_preserve_positions_when_sentences_are_excluded() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("windows.conllu");
    let corpus = temp.path().join("windows.lingcorpus");
    let exclusions = temp.path().join("exclude.json");
    let mut source = String::new();
    let mut excluded = Vec::new();
    let mut ordinal = 0;
    for sentences in [
        &[(4, true), (1, false), (4, true), (1, false), (2, true)][..],
        &[(3, true)],
        &[(1, false), (2, true), (1, false)],
    ] {
        source.push_str("# newdoc\n");
        for &(tokens, drop) in sentences {
            if drop {
                excluded.push(ordinal);
            }
            let word = if drop { "drop" } else { "keep" };
            for id in 1..=tokens {
                source.push_str(&format!(
                    "{id}\t{word}\t{word}\tNOUN\t_\t_\t0\troot\t_\t_\n"
                ));
            }
            source.push('\n');
            ordinal += 1;
        }
    }
    fs::write(&input, source).unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&corpus)
        .arg(&input)
        .assert()
        .success();
    let manifest: Value =
        serde_json::from_slice(&fs::read(corpus.join("manifest.json")).unwrap()).unwrap();
    fs::write(
        &exclusions,
        serde_json::json!({
            "analysis_identity": manifest["analysis_identity"],
            "sentence_ordinals": excluded,
        })
        .to_string(),
    )
    .unwrap();
    let run = |basis: Option<&str>, exclude: bool| {
        let mut command = lingrep();
        command
            .args([
                "--json",
                "summarize",
                "--by-window",
                "3",
                "--batch-sentences",
                "1",
                "--by-token-width",
                "--pattern",
                "keep := [text=keep].",
                "--corpus",
            ])
            .arg(&corpus);
        if let Some(basis) = basis {
            command.args(["--window-position-basis", basis]);
        }
        if exclude {
            command.arg("--exclude-sentences").arg(&exclusions);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        parse_jsonl(&output.stdout)
    };
    let rows = |events: &[Value]| {
        events
            .iter()
            .filter(|event| event["type"] == "window")
            .map(|event| event["data"].clone())
            .collect::<Vec<_>>()
    };
    let row = |doc, window, admitted| {
        serde_json::json!({
            "document_ordinal": doc, "window_ordinal": window,
            "sentences": admitted, "tokens": admitted, "counts": {"keep": admitted},
            "token_width_counts": {"keep": {"1": admitted}},
        })
    };

    let baseline = rows(&run(None, false));
    let default = run(None, true);
    let admitted = run(Some("admitted-tokens"), true);
    let original = run(Some("all-tokens"), true);
    assert!(default[0]["data"].get("position_basis").is_none());
    assert_eq!(admitted[0]["data"]["position_basis"], "admitted_tokens");
    assert_eq!(original[0]["data"]["position_basis"], "all_tokens");
    assert_eq!(rows(&admitted), rows(&default));
    assert_eq!(rows(&default), [row(0, 0, 2), row(2, 0, 2)]);
    assert_eq!(
        rows(&original),
        [row(0, 1, 1), row(0, 3, 1), row(2, 0, 1), row(2, 1, 1)]
    );
    assert_eq!(event(&original, "complete")["data"]["windows"], 4);

    let assignments = |data: &[Value]| {
        data.iter()
            .filter(|window| !window["counts"]["keep"].is_null())
            .map(|window| {
                (
                    window["document_ordinal"].clone(),
                    window["window_ordinal"].clone(),
                    window["counts"]["keep"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(assignments(&rows(&original)), assignments(&baseline));
    let rejected = lingrep()
        .args([
            "--json",
            "summarize",
            "--window-position-basis",
            "all-tokens",
            "--pattern",
            "[].",
            "--corpus",
        ])
        .arg(&corpus)
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--by-window"));
}

#[test]
fn summarize_reports_published_token_widths_for_span_keys_and_windows() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("widths.conllu");
    let corpus = temp.path().join("widths.lingcorpus");
    fs::write(
        &input,
        "1\tx\tx\tNOUN\t_\t_\t0\troot\t_\t_\n\
         2\ty\ty\tADJ\t_\t_\t1\tamod\t_\t_\n\
         3\tx\tx\tNOUN\t_\t_\t1\tdep\t_\t_\n\
         4\tx\tx\tNOUN\t_\t_\t1\tdep\t_\t_\n\
         5\ty\ty\tADJ\t_\t_\t4\tamod\t_\t_\n\n\
         1\tx\tx\tNOUN\t_\t_\t0\troot\t_\t_\n",
    )
    .unwrap();
    lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&corpus)
        .arg(input)
        .assert()
        .success();

    let run =
        |options: &[&str]| {
            let output = lingrep()
            .args([
                "summarize", "--by-token-width", "--pattern",
                "key: [$anchor.span.surface]\npattern noun := (?<anchor> [upos=NOUN]) [upos=ADJ]?.",
                "--corpus",
            ])
            .arg(&corpus)
            .args(options)
            .output()
            .unwrap();
            assert_success(&output);
            output.stdout
        };
    for workers in ["1", "4"] {
        let events = parse_jsonl(&run(&[
            "--json",
            "--grouping-coverage",
            "--workers",
            workers,
        ]));
        let rows = events
            .iter()
            .filter(|row| row["type"] == "summary")
            .map(|row| &row["data"])
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["token_width"], 1);
        assert_eq!(rows[1]["token_width"], 2);
        assert_eq!(rows[0]["count"], 2);
        assert_eq!(rows[1]["count"], 2);
        assert_eq!(rows[0]["group"], rows[1]["group"]);
        assert_eq!(
            event(&events, "complete")["data"]["grouping_coverage"][0]["records_presented"],
            4
        );
    }

    let output = run(&["--tsv"]);
    let widths = std::str::from_utf8(&output)
        .unwrap()
        .lines()
        .map(|line| {
            let columns = line.split('\t').collect::<Vec<_>>();
            assert_eq!(columns.len(), 4);
            let group = columns[2]
                .strip_prefix('"')
                .unwrap()
                .strip_suffix('"')
                .unwrap();
            let group: serde_json::Value =
                serde_json::from_str(&group.replace("\"\"", "\"")).unwrap();
            group["token_width"].as_u64().unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(widths, [1, 2]);

    let window = parse_jsonl(&run(&["--json", "--by-window", "16"]));
    assert_eq!(window[1]["data"]["counts"]["noun"], 4);
    assert_eq!(
        window[1]["data"]["token_width_counts"]["noun"],
        serde_json::json!({"1":2,"2":2})
    );
}

#[test]
fn summary_routes_agree_on_published_groups_and_coverage() {
    let fixture = QueryFixture::new();
    let run = |prepared: bool, extra: &[&str]| {
        let mut cmd = lingrep();
        cmd.args([
            "summarize",
            "--json",
            "--workers",
            "2",
            "--by-document",
            "--grouping-coverage",
            "--patterns",
        ])
        .arg(&fixture.patterns)
        .args(extra);
        if prepared {
            cmd.arg("--corpus").arg(&fixture.artifact);
        } else {
            cmd.arg("--dict-path")
                .arg(fixture.dictionary.path())
                .arg(&fixture.root);
        }
        let output = cmd.output().unwrap();
        assert_success(&output);
        let events = parse_jsonl(&output.stdout);
        let complete = &event(&events, "complete")["data"];
        let rows = summary_events(&events);
        assert!(!rows.is_empty());
        assert!(complete["grouping_coverage"].is_array());
        serde_json::json!({
            "rows": rows,
            "counters": complete["counters"],
            "grouping_coverage": complete["grouping_coverage"],
            "definition_coverage": complete["definition_coverage"],
            "policy_drops": complete["policy_drops"]
        })
    };

    fs::write(
        &fixture.patterns,
        r#"output_name: "pets"
pattern cat := [text=猫].
output_name: "pets"
pattern dog := [text=犬].
output_name: "pets"
pattern bird := [text=鳥].
"#,
    )
    .unwrap();
    let shared = run(false, &[]);
    assert_eq!(
        shared["definition_coverage"]["emitting"],
        serde_json::json!({
            "with_matches": 2, "without_matches": ["bird"]
        })
    );
    assert_eq!(run(true, &[]), shared);
    assert_eq!(run(true, &["--trace-policy", "1"]), shared);

    for source in [
        "pattern animal := [text in {猫, 犬}].",
        "key: [text]\noutput_name: \"pets\"\npattern animal := [text in {猫, 犬}].",
        "key: [dep.rel]\npattern missing := [].\npattern present := [].",
        "pattern first := [].\npattern second := [].\npolicy\nresolve all rank: [longest, start, end, pattern].\nend",
    ] {
        fs::write(&fixture.patterns, source).unwrap();
        let expected = run(false, &[]);
        assert_eq!(run(true, &[]), expected, "{source}");
        assert_eq!(run(true, &["--trace-policy", "1"]), expected, "{source}");
    }
}

#[test]
fn prepared_summary_retries_a_single_sentence_block_after_batch_output_exhaustion() {
    let dictionary = MiniDictionary::new();
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("sentences.txt");
    let artifact = temp.path().join("sentences.lingcorpus");
    fs::write(&input, "猫。\n".repeat(257)).unwrap();
    assert_success(
        &lingrep()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .arg("--output")
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );

    let run = |workers: &str, batch: &str, options: &[&str]| {
        let result = lingrep()
            .env("LINGREP_TEST_MATCH_OUTPUT_BYTES", "4096")
            .args([
                "--json",
                "summarize",
                "--workers",
                workers,
                "--batch-sentences",
                batch,
                "--by-document",
                "--pattern",
                "cats := [text=猫]+.",
                "--corpus",
            ])
            .arg(&artifact)
            .args(options)
            .output()
            .unwrap();
        assert_success(&result);
        parse_jsonl(&result.stdout)
    };

    let counters = |rows: &[serde_json::Value]| event(rows, "complete")["data"]["counters"].clone();
    for (workers, batch) in [("1", "257"), ("2", "256"), ("2", "31")] {
        let reference = run(workers, batch, &["--trace-policy", "1"]);
        let wave = run(workers, batch, &[]);
        assert_eq!(event(&wave, "document"), event(&reference, "document"));
        assert_eq!(summary_events(&wave), summary_events(&reference));
        assert_eq!(counters(&wave), counters(&reference));
        assert_eq!(counters(&wave)["matches_found"], 257);
    }
}

#[cfg(feature = "bench-instrumentation")]
#[test]
fn instrumentation_window_rollover_materializes_only_global_winners() {
    use std::fmt::Write;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("rollover.conllu");
    let work = dir.path().join("work.json");
    let mut corpus = String::new();
    for i in 0..=65_536 {
        let word = i % 128 + 1;
        writeln!(corpus, "{word}\tword{i}\t_\tNOUN\t_\t_\t0\troot\t_\t_").unwrap();
        if word == 128 {
            corpus.push('\n');
        }
    }
    corpus.push('\n');
    fs::write(&input, corpus).unwrap();
    let output = lingrep_without_dictionary()
        .env("LINGREP_PIPELINE_WORK", &work)
        .args([
            "summarize",
            "--json",
            "--workers",
            "1",
            "--input-format",
            "conllu",
            "--top",
            "1",
            "--pattern",
            "key: [text]\npattern word := [].",
        ])
        .arg(input)
        .output()
        .unwrap();
    assert_success(&output);
    let metrics: serde_json::Value = serde_json::from_slice(&fs::read(work).unwrap()).unwrap();
    assert_eq!(metrics["window_partial_keys"], 65_537);
    assert_eq!(metrics["window_rows_materialized"], 1);
    assert_eq!(metrics["summary_values_interned"], 0);
    assert!(metrics["spill_records_encoded"].as_u64().unwrap() >= 65_537);
    assert_eq!(
        metrics["spill_records_decoded"],
        metrics["spill_records_encoded"]
    );
    assert_eq!(summary_events(&parse_jsonl(&output.stdout)).len(), 1);
}

#[cfg(feature = "bench-instrumentation")]
#[test]
fn instrumentation_summary_interns_only_after_shard_migration() {
    for (limit, interned, reused, expanded) in [(2, 3, 1, 2), (3, 0, 0, 0)] {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work.json");
        let output = lingrep_without_dictionary()
            .env("LINGREP_PIPELINE_WORK", &work)
            .env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", limit.to_string())
            .args([
                "summarize",
                "--json",
                "--workers",
                "1",
                "--input-format",
                "conllu",
                "--pattern",
                "key: [text, upos]\npattern noun := [upos=NOUN].",
                "-",
            ])
            .write_stdin(
                "1\t猫\t_\tNOUN\t_\t_\t0\troot\t_\t_\n\n1\t犬\t_\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
            )
            .output()
            .unwrap();
        assert_success(&output);
        let metrics: serde_json::Value = serde_json::from_slice(&fs::read(work).unwrap()).unwrap();
        assert_eq!(metrics["summary_values_interned"], interned);
        assert_eq!(metrics["summary_values_reused"], reused);
        assert_eq!(metrics["summary_keys_expanded"], expanded);
        assert_eq!(summary_events(&parse_jsonl(&output.stdout)).len(), 2);
        if limit == 3 {
            assert_eq!(metrics["spill_records_encoded"], 0);
        }
    }
}

#[cfg(feature = "bench-instrumentation")]
#[test]
fn instrumentation_counts_sorted_runs_and_merges_under_a_four_key_limit() {
    use std::fmt::Write;
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("work.json");
    let mut input = String::new();
    for word in 0..48 {
        writeln!(input, "1\titem{word}\t_\tNOUN\t_\t_\t0\troot\t_\t_\n").unwrap();
    }
    let output = lingrep_without_dictionary()
        .env("LINGREP_PIPELINE_WORK", &report)
        .env("LINGREP_TEST_SUMMARY_RESIDENT_KEYS", "4")
        .env("LINGREP_TEST_SUMMARY_MERGE_FAN_IN", "2")
        .args([
            "summarize",
            "--json",
            "--workers",
            "1",
            "--input-format",
            "conllu",
            "--pattern",
            "key: [text, upos]\npattern noun := [upos=NOUN].",
            "-",
        ])
        .write_stdin(input)
        .output()
        .unwrap();
    assert_success(&output);
    let work: serde_json::Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(work["spill_peak_pending_keys"], 4);
    let runs = work["spill_runs"].as_u64().unwrap();
    let merges = work["spill_merges"].as_u64().unwrap();
    assert!(merges > 0 && runs > merges);
    assert!(work["spill_run_bytes"].as_u64().unwrap() > runs);
}

#[cfg(feature = "bench-instrumentation")]
#[test]
fn instrumentation_postings_retain_one_offset_per_distinct_lemma() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("items.conllu");
    let artifact = dir.path().join("items.lingcorpus");
    let report = dir.path().join("work.json");
    fs::write(&input, "1\ta\tx\tNOUN\t_\t_\t0\troot\t_\t_\n2\tb\tx\tNOUN\t_\t_\t1\tdep\t_\t_\n3\tc\ty\tNOUN\t_\t_\t1\tdep\t_\t_\n\n").unwrap();
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--input-format", "conllu", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .unwrap(),
    );
    let output = lingrep_without_dictionary()
        .env("LINGREP_PIPELINE_WORK", &report)
        .args([
            "summarize",
            "--json",
            "--pattern",
            "absent := [upos=VERB].",
            "--corpus",
        ])
        .arg(artifact)
        .output()
        .unwrap();
    assert_success(&output);
    let work: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(work["postings_directory_heap_bytes"], 2 * size_of::<u32>());
}
