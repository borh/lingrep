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
//! `matches` publishes post-policy records by default, and raw on request.
//!
//! Policy applies by default on every execution surface, while the raw
//! canonical stream remains requestable.
//! What is asserted is complete record identity — pattern *and* span — because
//! `output_name` changes a record's identity while leaving the record count
//! untouched, so a count assertion here would pass while publishing the wrong
//! names.

use std::path::PathBuf;
use std::process::Output;

use lingrep_core::token_match::{TokenAttributeIndex, TokenInfo};
use tempfile::TempDir;

use crate::support::{build_single_sentence_artifact, lingrep_without_dictionary, parse_jsonl};

const CROSS_SURFACE_CATALOG: &str = r#"
fragment COPULA := [lemma=だ].

output_name: "published"
trimmed := [text=研究] [lemma=だ].

final_only := [text=研究].

plain := [text=研究].

policy
  detach @trimmed with: @COPULA, relation: at_end, evidence: raw.
  admit @final_only terminal: {exact: true, anchor: sentence_end}.
end
"#;

struct PreparedPolicyFixture {
    _directory: TempDir,
    patterns: PathBuf,
    artifact: PathBuf,
}

impl PreparedPolicyFixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("policy fixture directory");
        let patterns = directory.path().join("policy.lx");
        let artifact = directory.path().join("policy.lingcorpus");
        std::fs::write(&patterns, CROSS_SURFACE_CATALOG).expect("write policy catalog");

        let input = directory.path().join("policy.conllu");
        std::fs::write(
            &input,
            "# text = 研究だ。\n1\t研究\t研究\tNOUN\t_\t_\t0\troot\t_\tSpaceAfter=No\n2\tだ\tだ\tAUX\t_\t_\t1\tcop\t_\tSpaceAfter=No\n3\t。\t。\tPUNCT\t_\t_\t1\tpunct\t_\t_\n\n",
        )
        .expect("write policy sentence");
        let build = lingrep_without_dictionary()
            .args(["corpus", "build", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .expect("ling runs");
        assert_success(&build, "corpus build");

        Self {
            _directory: directory,
            patterns,
            artifact,
        }
    }

    fn run(&self, subcommand: &[&str]) -> Output {
        let mut command = lingrep_without_dictionary();
        command.args(subcommand);
        if !subcommand.contains(&"--tsv") {
            command.arg("--json");
        }
        command.arg("--patterns").arg(&self.patterns);
        command
            .arg("--corpus")
            .arg(&self.artifact)
            .output()
            .expect("ling runs")
    }
}

#[test]
fn summary_reports_authored_definition_coverage_before_display_limits() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        r#"
set NOUNS := {NOUN}.
set UNUSED := {ADJ}.
fragment NOMINAL := [upos in @NOUNS].
fragment NESTED := @NOMINAL.
fragment ALTERNATE := [text=other].
fragment UNUSED_HELPER := [upos in @UNUSED].
output_name: "shared"
hit := (@NESTED | @ALTERNATE).
output_name: "shared"
miss := @UNUSED_HELPER.
copula := [lemma=だ].
"#,
    )
    .expect("write coverage catalog");
    for args in [&["summarize"][..], &["summarize", "--top", "1"]] {
        let output = fixture.run(args);
        assert_success(&output, "summarize");
        let records = parse_jsonl(&output.stdout);
        let complete = records.iter().find(|record| record["type"] == "complete");
        assert_eq!(
            complete.expect("complete record")["data"]["definition_coverage"],
            serde_json::json!({
                "emitting": {"with_matches": 2, "without_matches": ["miss"]},
                "fragments": {"reachable": 3, "unreachable": ["UNUSED_HELPER"]},
                "sets": {"reachable": 1, "unreachable": ["UNUSED"]}
            }),
        );
    }
}

#[test]
fn policy_drop_summary_keeps_authored_names_and_the_first_blocking_cohort() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        r#"
output_name: "alias"
winner := [text=研究] [lemma=だ].
loser := [text=研究].
policy
  resolve patterns rank: [longest, start, end, pattern].
  admit @winner terminal: {exact: true, anchor: sentence_end}.
end
"#,
    )
    .unwrap();
    let baseline = fixture.run(&["summarize"]);
    let attributed = fixture.run(&["summarize", "--policy-drops"]);
    assert_success(&baseline, "baseline");
    assert_success(&attributed, "policy drops");
    let mut attributed = parse_jsonl(&attributed.stdout);
    let data = attributed
        .iter_mut()
        .find(|event| event["type"] == "complete")
        .unwrap()["data"]
        .as_object_mut()
        .unwrap();
    let report = data.remove("policy_drops").expect("policy drop report");
    assert_eq!(
        report["rows"],
        serde_json::json!([
            {"statement": 1, "dropped_definition": "loser", "cause": "resolve_witness", "witness": "winner", "count": 1},
            {"statement": 2, "dropped_definition": "winner", "cause": "statement", "count": 1}
        ])
    );
    assert_eq!(report["statements"][0]["line"], 6);
    assert_eq!(report["statements"][0]["dropped"], 1);
    assert_eq!(report["statements"][1]["dropped"], 1);
    let mut baseline = parse_jsonl(&baseline.stdout);
    for event in attributed.iter_mut().chain(baseline.iter_mut()) {
        lingrep_cli_common::protocol::query::normalize_run_variance(event);
    }
    assert_eq!(attributed, baseline);
}

#[test]
fn policy_drop_summary_identifies_an_override_added_statement() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        "wide := [text=研究] [lemma=だ].\nshort := [text=研究].",
    )
    .unwrap();
    let attributed = fixture.run(&["summarize", "--policy-drops", "--overlaps", "longest"]);
    assert_success(&attributed, "policy drops");
    let events = parse_jsonl(&attributed.stdout);
    let report = &events
        .iter()
        .find(|event| event["type"] == "complete")
        .unwrap()["data"]["policy_drops"];
    assert_eq!(report["statements"][0]["source_kind"], "overlap_override");
    assert!(report["statements"][0]["line"].is_null());
    assert_eq!(
        report["rows"],
        serde_json::json!([
            {"statement": 1, "dropped_definition": "short", "cause": "resolve_witness", "witness": "wide", "count": 1}
        ])
    );
}

fn assert_success(output: &Output, surface: &str) {
    assert!(
        output.status.success(),
        "{surface} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn match_records(output: &Output) -> Vec<(String, u64, u64)> {
    parse_jsonl(&output.stdout)
        .into_iter()
        .filter(|record| record["type"] == "match")
        .map(|record| {
            let data = &record["data"];
            (
                data["pattern"].as_str().expect("pattern").to_owned(),
                data["span"]["start"].as_u64().expect("start"),
                data["span"]["end"].as_u64().expect("end"),
            )
        })
        .collect()
}

fn summary_names(output: &Output) -> Vec<String> {
    parse_jsonl(&output.stdout)
        .into_iter()
        .filter(|record| record["type"] == "summary")
        .map(|record| {
            record["data"]["pattern"]
                .as_str()
                .expect("summary pattern")
                .to_owned()
        })
        .collect()
}

#[test]
fn publication_surfaces_share_one_policy_projection() {
    let fixture = PreparedPolicyFixture::new();

    let matches = fixture.run(&["matches"]);
    assert_success(&matches, "matches");
    let mut published = match_records(&matches);
    published.sort();
    assert_eq!(
        published,
        [("plain".to_owned(), 0, 1), ("published".to_owned(), 0, 1),]
    );

    let raw = fixture.run(&["matches", "--raw-matches"]);
    assert_success(&raw, "matches --raw-matches");
    let mut raw_records = match_records(&raw);
    raw_records.sort();
    assert_eq!(
        raw_records,
        [
            ("final_only".to_owned(), 0, 1),
            ("plain".to_owned(), 0, 1),
            ("trimmed".to_owned(), 0, 2),
        ],
        "raw output keeps authored identity and span while stripping synthesized evidence"
    );

    let summarize = fixture.run(&["summarize"]);
    assert_success(&summarize, "summarize");
    let mut summarized = summary_names(&summarize);
    summarized.sort();
    assert_eq!(summarized, ["plain", "published"]);
}

#[test]
fn metadata_rank_precedes_position_ties_and_follows_length() {
    let fixture = PreparedPolicyFixture::new();
    let source = r#"
layer: "S2"
a := 研究.
layer: "S3"
z := 研究.
fragment EVIDENCE := [upos=PUNCT].
policy
  resolve patterns rank: [longest, {layer: ["S3", "S2"]}, start, end, pattern].
  exclude @z with: @EVIDENCE, relation: before, evidence: raw.
end
"#;
    std::fs::write(&fixture.patterns, source).unwrap();
    let matches = fixture.run(&["matches", "--evidence"]);
    assert_success(&matches, "metadata rank");
    assert_eq!(match_records(&matches), vec![("z".into(), 0, 1)]);

    std::fs::write(
        &fixture.patterns,
        source.replace("a := 研究.", "a := 研究 だ."),
    )
    .unwrap();
    let matches = fixture.run(&["matches"]);
    assert_success(&matches, "longest before metadata rank");
    assert_eq!(match_records(&matches), vec![("a".into(), 0, 2)]);

    std::fs::write(&fixture.patterns, source.replace("layer: \"S2\"\n", "")).unwrap();
    let invalid = fixture.run(&["matches"]);
    assert!(!invalid.status.success());
    assert_eq!(
        parse_jsonl(&invalid.stderr)[0]["data"]["code"],
        "InvalidPolicyValue"
    );
}

#[test]
fn a_misspelled_policy_key_warns_through_check_without_failing() {
    // `output_namme` is inert because it is not a recognized key,
    // and inert-but-plausible is invisible by reading, which is the whole
    // reason the diagnostic exists. It must reach the researcher through the
    // command they already run, and it must not fail the catalog: the pattern
    // is well-formed and matches correctly.
    let directory = tempfile::tempdir().expect("temp dir");
    let catalog_path = directory.path().join("typo.lx");
    std::fs::write(
        &catalog_path,
        "output_namme: \"x\"\ntypo := [text=\u{7814}].\n",
    )
    .expect("write catalog");

    let output = lingrep_without_dictionary()
        .arg("check")
        .arg("--json")
        .arg("--patterns")
        .arg(&catalog_path)
        .output()
        .expect("ling runs");
    assert!(
        output.status.success(),
        "a suspected typo must not fail check: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let records = parse_jsonl(&output.stdout);
    let warnings = records
        .iter()
        .find(|record| record["type"] == "check")
        .map(|record| record["data"]["warnings"].clone())
        .expect("check emits a result record");
    let warnings = warnings.as_array().expect("warnings is an array");
    let typo = warnings
        .iter()
        .find(|warning| warning["code"] == "SuspiciousPolicyKey")
        .unwrap_or_else(|| panic!("no SuspiciousPolicyKey warning in {warnings:#?}"));
    let message = typo["message"].as_str().expect("message");
    assert!(
        message.contains("output_namme") && message.contains("output_name"),
        "the warning must name both the typo and the suggestion: {message}"
    );
}

/// A transform's unit, key, and tags reach JSONL, and
/// the attributes they read are cached even though no predicate names them.
///
/// Tested over a *prepared* artifact. A prepared run projects only the
/// attributes required by the run; deriving that set from the compiled
/// automaton alone would let a catalog matching on `text` while keying on
/// `lemma` and guarding on `upos` publish correct records from a text corpus
/// and empty ones from an artifact, with no error either way.
const DERIVING_CATALOG: &str = r#"
key: [$noun.lemma]
transform: [{op: "drop_edge", edge: "trailing", drop: "[upos=AUX]"}, {op: "join"}]
tags: {kind: "nominal"}
pattern derived := (?<noun> [text=研究]) (?<cop> [text=だ]).
"#;

struct DerivingFixture {
    _directory: TempDir,
    patterns: PathBuf,
    artifact: PathBuf,
}

/// One statement that acts and one that cannot, over the same sentence.
///
/// The `detach` narrows `derived` off the trailing AUX; the `resolve` sees a
/// single candidate, so a contest it wins changes nothing. Both are needed:
/// the first proves a statement's own numbers are reported, the second that a
/// statement reports at all when its numbers are zero.
///
/// Separate from [`DERIVING_CATALOG`] rather than bolted onto it. A statement
/// that acts changes published records by construction, and that catalog's
/// other tests assert on the records it publishes today.
const STATEMENT_CATALOG: &str = r#"
fragment COP := [upos=AUX].
pattern derived := [text=研究] [text=だ].
policy
  resolve all rank: [longest, start, end, pattern].
  detach @derived with: @COP, relation: at_end, evidence: raw.
end
"#;

impl DerivingFixture {
    fn new() -> Self {
        Self::with_catalog(DERIVING_CATALOG)
    }

    fn with_catalog(catalog: &str) -> Self {
        let directory = tempfile::tempdir().expect("deriving fixture directory");
        let patterns = directory.path().join("deriving.lx");
        let artifact = directory.path().join("deriving.lingcorpus");
        std::fs::write(&patterns, catalog).expect("write deriving catalog");

        let token = |orth: &str, lemma: &str, pos: &str| {
            let mut token = TokenInfo::default();
            token.set(TokenAttributeIndex::Orth, orth.into());
            token.set(TokenAttributeIndex::Surface, orth.into());
            token.set(TokenAttributeIndex::Lemma, lemma.into());
            token.set(TokenAttributeIndex::Pos, pos.into());
            token
        };

        tokio::runtime::Runtime::new()
            .expect("deriving fixture runtime")
            .block_on(build_single_sentence_artifact(
                &artifact,
                "研究だ。",
                &[
                    token("研究", "研究", "NOUN"),
                    token("だ", "だ", "AUX"),
                    token("。", "。", "PUNCT"),
                ],
            ));

        Self {
            _directory: directory,
            patterns,
            artifact,
        }
    }

    fn run(&self, subcommand: &[&str]) -> Output {
        let mut command = lingrep_without_dictionary();
        command.args(subcommand);
        if !subcommand.contains(&"--tsv") {
            command.arg("--json");
        }
        command.arg("--patterns").arg(&self.patterns);
        command
            .arg("--corpus")
            .arg(&self.artifact)
            .output()
            .expect("ling runs")
    }
}

#[test]
fn a_transformed_record_publishes_its_unit_key_and_tags() {
    let fixture = DerivingFixture::new();

    let output = fixture.run(&["matches"]);
    assert_success(&output, "matches");
    let records = parse_jsonl(&output.stdout);
    let matched = records
        .iter()
        .find(|record| record["type"] == "match")
        .unwrap_or_else(|| panic!("no match record in {records:#?}"));
    let data = &matched["data"];

    assert_eq!(
        (data["span"]["start"].as_u64(), data["span"]["end"].as_u64()),
        (Some(0), Some(1)),
        "drop_edge removed the trailing AUX from the published span"
    );
    assert_eq!(data["unit"], "研究", "join rendered the shortened span");
    assert_eq!(
        data["key"],
        serde_json::json!([{
            "kind": "scalar",
            "name": "$noun.lemma",
            "value": "研究"
        }])
    );
    assert_eq!(
        data["tags"],
        serde_json::json!([{"name": "kind", "value": "nominal"}])
    );
    // The capture survived the rewrite, so it is still published — and its span
    // is the post-rewrite one, which here equals the raw one.
    assert_eq!(
        data["captures"],
        serde_json::json!([{
            "name": "noun",
            "hygienic_path": "derived/noun",
            "span": {"start": 0, "end": 1}
        }])
    );

    let complete = records
        .iter()
        .find(|record| record["type"] == "complete")
        .unwrap_or_else(|| panic!("no complete record in {records:#?}"));
    assert_eq!(
        complete["data"]["counters"]["records_unkeyed"],
        serde_json::Value::Null,
        "every record was keyable, so the counter stays absent"
    );
}

#[test]
fn the_raw_stream_carries_no_derived_fields_at_all() {
    // `--raw-matches` requests raw spans and captures, so it must publish
    // neither transform output nor
    // fields whose absence would otherwise read as "the catalog declared none".
    let fixture = DerivingFixture::new();

    let output = fixture.run(&["matches", "--raw-matches"]);
    assert_success(&output, "matches --raw-matches");
    let records = parse_jsonl(&output.stdout);
    let matched = records
        .iter()
        .find(|record| record["type"] == "match")
        .unwrap_or_else(|| panic!("no match record in {records:#?}"));
    let data = &matched["data"];

    assert_eq!(
        (data["span"]["start"].as_u64(), data["span"]["end"].as_u64()),
        (Some(0), Some(2)),
        "the raw span keeps the token the transform would have dropped"
    );
    for absent in ["unit", "key", "tags"] {
        assert_eq!(
            data[absent],
            serde_json::Value::Null,
            "{absent} must be absent from the raw stream"
        );
    }
}

/// A guard attribute no predicate mentions is still cached for a prepared run.
///
/// The eager prepared path reconstructs exactly the attributes the run asked
/// for, and that set came from the compiled automaton alone. A `drop_edge`
/// guard on `pos` over a catalog matching on `orth` therefore saw tokens with
/// no `pos` at all — and a token lacking an attribute satisfies neither
/// polarity of a predicate, so the guard silently admitted nothing and the
/// transform became a no-op. No error, no counter, just an untransformed span.
///
/// TSV rather than JSONL because the JSONL path defers completion and fills
/// every attribute of the matched span before publication, which hides the
/// defect on exactly the format that would otherwise show it.
#[test]
fn a_prepared_run_caches_the_attributes_only_the_policy_reads() {
    let fixture = DerivingFixture::new();

    let output = fixture.run(&["matches", "--tsv"]);
    assert_success(&output, "matches --tsv");
    let row = String::from_utf8(output.stdout).expect("tsv is utf-8");
    let fields: Vec<&str> = row.trim_end().split('\t').collect();
    assert_eq!(
        (fields[6], fields[7]),
        ("0", "1"),
        "the trailing AUX must be dropped; an unprojected `pos` would leave 0..2 in {row:?}"
    );
    assert_eq!(
        fields[9], "研究",
        "and the published surface follows the transformed span"
    );
}

#[test]
fn trace_policy_zero_reports_the_dropped_capture_total() {
    let fixture = DerivingFixture::new();

    // `cop` covers the trailing AUX, which the `drop_edge` transform removes —
    // so the capture leaves the published span and is dropped. A `detach`
    // would not serve: it counts into `ProgramStats` per statement, and
    // `PolicyStats::captures_dropped` is the transforms' counter.
    let output = fixture.run(&["matches", "--trace-policy", "0"]);
    assert_success(&output, "matches --trace-policy 0");
    let report = String::from_utf8_lossy(&output.stderr);

    assert_eq!(
        report,
        "policy totals (0 statements, 1 capture dropped)\n  \
         This catalog declares no policy statements.\n"
    );
}

/// The totals line for each statement carries its source text and its counts.
///
/// A researcher asking "did my `detach` do anything" is asking about one
/// statement, and a per-run total cannot answer it. The label comes from the
/// catalog rather than from this formatter, so a statement the author rewords
/// reports under the new text without this command being touched.
#[test]
fn the_totals_report_each_statement_by_its_source_text_and_counts() {
    let fixture = DerivingFixture::with_catalog(STATEMENT_CATALOG);

    let output = fixture.run(&["matches", "--trace-policy", "0"]);
    assert_success(&output, "matches --trace-policy 0");
    let progress = String::from_utf8_lossy(&output.stderr);

    assert!(
        progress.contains("detach @derived with: @COP, relation: at_end, evidence: raw."),
        "the statement's own text: {progress}"
    );
    assert!(
        progress.contains("narrowed 1"),
        "what the detach did: {progress}"
    );
}

/// A statement that never fired still reports its line.
///
/// "Ran and did nothing" and "was never reached" are the same observation only
/// if the line is missing, and the first is the answer a researcher debugging
/// an inert statement needs. `ProgramStats::for_program` sizes from the program
/// for exactly this reason, and a formatter that filtered on activity would
/// undo it.
#[test]
fn an_inert_statement_still_reports_its_line() {
    let fixture = DerivingFixture::with_catalog(STATEMENT_CATALOG);

    let output = fixture.run(&["matches", "--trace-policy", "0"]);
    assert_success(&output, "matches --trace-policy 0");
    let progress = String::from_utf8_lossy(&output.stderr);

    // The `resolve` contests a field of one, so it can drop nothing.
    assert!(
        progress.contains("resolve all rank: [longest, start, end, pattern]."),
        "the inert statement is still named: {progress}"
    );
    assert!(
        progress.contains("dropped 0"),
        "and reports zeroes rather than vanishing: {progress}"
    );
}

/// Two records from one sentence, so a capacity of one leaves something out.
///
/// [`STATEMENT_CATALOG`] matches once, and a trace that collected everything it
/// was offered can never reach its bound.
const TWO_RECORD_CATALOG: &str = r#"
fragment COP := [upos=AUX].
pattern derived := [text=研究] [text=だ].
pattern noun := [text=研究].
policy
  detach @derived with: @COP, relation: at_end, evidence: raw.
end
"#;

#[test]
fn policy_trace_is_written_to_stderr_without_changing_match_records() {
    let fixture = DerivingFixture::with_catalog(STATEMENT_CATALOG);

    let traced = fixture.run(&["matches", "--trace-policy", "10"]);
    assert_success(&traced, "matches --trace-policy 10");
    let stderr = String::from_utf8_lossy(&traced.stderr);

    assert!(
        stderr.contains("policy trace (1 record)"),
        "missing policy trace on stderr: {stderr}"
    );
    assert!(
        stderr.contains("detach @derived with: @COP, relation: at_end, evidence: raw."),
        "missing statement text: {stderr}"
    );
    assert!(stderr.contains("→ 0..1"), "missing narrowed span: {stderr}");

    let untraced = fixture.run(&["matches"]);
    assert_success(&untraced, "matches");
    // The match records only. A JSONL run also publishes a `run` and a
    // `complete` record, and those carry a fresh `run_id` and an elapsed time,
    // so comparing whole streams would compare the clock.
    let published = |output: &Output| {
        parse_jsonl(&output.stdout)
            .into_iter()
            .filter(|record| record["type"] == "match")
            .collect::<Vec<_>>()
    };
    assert_eq!(
        published(&traced),
        published(&untraced),
        "explaining a run must not change what it publishes"
    );
    assert!(
        !published(&traced).is_empty(),
        "the comparison must have something to compare"
    );
}

/// A statement too long for one line is elided at display, never at storage.
///
/// The definition name is padded to push the statement past the display width.
/// What it matches is irrelevant — the statement selects it and that is enough
/// to put its label on a trace line.
///
/// The fixture exceeds the display width by enough that a small width change
/// cannot accidentally turn this into a boundary test.
const LONG_STATEMENT_CATALOG: &str = r#"
fragment COP := [upos=AUX].
pattern derived_with_a_deliberately_long_authored_name := [text=研究] [text=だ].
policy
  detach @derived_with_a_deliberately_long_authored_name with: @COP, relation: at_end, evidence: raw.
end
"#;

/// A long statement is shortened on the line, and only on the line.
///
/// The stored label is what a compile diagnostic quotes back to the author, so
/// shortening it there would send them looking for text their file does not
/// contain. Shortening it here keeps a trace readable at a terminal width.
#[test]
fn a_long_statement_is_elided_on_its_trace_line() {
    let fixture = DerivingFixture::with_catalog(LONG_STATEMENT_CATALOG);

    let output = fixture.run(&["matches", "--trace-policy", "10"]);
    assert_success(&output, "matches --trace-policy 10");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The totals above the trace quote each statement in full.
    let progress = &stderr[stderr.find("policy trace (").expect("a trace")..];

    assert!(
        progress.contains(
            "detach @derived_with_a_deliberately_long_authored_name with: @COP, relation: at_end, evi…"
        ),
        "the line carries a prefix and an ellipsis: {progress}"
    );
    assert!(
        !progress.contains("evidence: raw."),
        "and not the whole statement: {progress}"
    );
}

#[test]
fn a_truncated_trace_says_so() {
    let fixture = DerivingFixture::with_catalog(TWO_RECORD_CATALOG);

    let output = fixture.run(&["matches", "--trace-policy", "1"]);
    assert_success(&output, "matches --trace-policy 1");
    let progress = String::from_utf8_lossy(&output.stderr);

    assert!(
        progress.contains("policy trace truncated at 1 records"),
        "the cap was reached and must be reported: {progress}"
    );

    // The same catalog under a capacity that fits must not claim truncation,
    // or the assertion above would pass for a trace that always says so.
    let complete = fixture.run(&["matches", "--trace-policy", "10"]);
    assert_success(&complete, "matches --trace-policy 10");
    let progress = String::from_utf8_lossy(&complete.stderr);
    assert!(
        progress.contains("policy trace (2 records)"),
        "both records are explained: {progress}"
    );
    assert!(
        !progress.contains("truncated"),
        "and nothing was left out: {progress}"
    );
}

#[test]
fn every_publishing_surface_reports_what_policy_did() {
    let fixture = DerivingFixture::with_catalog(STATEMENT_CATALOG);

    for surface in ["matches", "summarize"] {
        let counters = fixture.run(&[surface, "--trace-policy", "0"]);
        assert_success(&counters, &format!("{surface} --trace-policy 0"));
        let progress = String::from_utf8_lossy(&counters.stderr);
        assert!(
            progress.contains("detach @derived with: @COP, relation: at_end, evidence: raw."),
            "{surface} names the statement by its own source text: {progress}"
        );
        assert!(
            progress.contains("resolve all rank: [longest, start, end, pattern]."),
            "{surface} names the inert statement too: {progress}"
        );

        // And the per-record explanation, which is a separate flag on each.
        let traced = fixture.run(&[surface, "--trace-policy", "10"]);
        assert_success(&traced, &format!("{surface} --trace-policy 10"));
        let progress = String::from_utf8_lossy(&traced.stderr);
        assert!(
            progress.contains("policy trace ("),
            "{surface} explains individual records: {progress}"
        );
        assert!(
            progress.contains("→ not selected") || progress.contains("→ kept"),
            "{surface} reports per-statement outcomes: {progress}"
        );
    }
}

#[test]
fn trace_policy_capacity_selects_totals_or_totals_and_trace_under_every_progress_mode() {
    let fixture = DerivingFixture::with_catalog(STATEMENT_CATALOG);
    let totals = "policy totals (2 statements)\n  \
         resolve all rank: [longest, start, end, pattern]. (5) → dropped 0, narrowed 0\n  \
         detach @derived with: @COP, relation: at_end, evidence: raw. (6) → dropped 0, narrowed 1\n";

    for surface in ["matches", "summarize"] {
        for progress in ["auto", "always", "never"] {
            let label = format!("{surface} --progress {progress}");
            let zero = fixture.run(&[surface, "--progress", progress, "--trace-policy", "0"]);
            assert_success(&zero, &label);
            let stderr = String::from_utf8_lossy(&zero.stderr);
            assert!(stderr.ends_with(totals), "{label}: {stderr}");
            assert!(!stderr.contains("policy trace"), "{label}: {stderr}");

            let traced = fixture.run(&[surface, "--progress", progress, "--trace-policy", "10"]);
            assert_success(&traced, &label);
            let stderr = String::from_utf8_lossy(&traced.stderr);
            let report = &stderr[stderr.find("policy totals").expect(&label)..];
            assert!(report.starts_with(totals), "{label}: {stderr}");
            assert!(
                report[totals.len()..].starts_with("policy trace (1 record)\n"),
                "{label}: {stderr}"
            );

            let unrequested = fixture.run(&[surface, "--progress", progress]);
            assert_success(&unrequested, &label);
            let stderr = String::from_utf8_lossy(&unrequested.stderr);
            assert!(!stderr.contains("policy"), "{label}: {stderr}");
        }
    }
}

#[test]
fn exact_terminal_policy_supplies_sentence_final_matches_and_counts() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        r#"
anchor: {name: "content_end", exclude: "TRAILING_PUNCTUATION"}
max_nesting: {depth: 0, witness: ["研究だ|。"], divergence: ["研究だ|（田中）。"]}
fragment TRAILING_PUNCTUATION := [upos=PUNCT]+.
internal := [text=研究].
tail := [text=だ].
full := [text=研究] [text=だ].
policy
  admit all terminal: {exact: true, anchor: content_end}.
end
"#,
    )
    .unwrap();
    let matches = fixture.run(&["matches"]);
    assert_success(&matches, "matches");
    let mut records = match_records(&matches);
    records.sort();
    assert_eq!(records, [("full".into(), 0, 2), ("tail".into(), 1, 2)]);
    let summary = fixture.run(&["summarize"]);
    assert_success(&summary, "summarize");
    let mut names = summary_names(&summary);
    names.sort();
    assert_eq!(names, ["full", "tail"]);
    let rows = parse_jsonl(&summary.stdout)
        .into_iter()
        .filter(|row| row["type"] == "summary")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["data"]["count"] == 1));
}

#[test]
fn sentence_final_command_is_not_part_of_the_cli() {
    assert!(lingrep::cli::Cli::try_parse_from(["ling", "sentence-final"]).is_err());
}

const RESOLVING_CATALOG: &str = r#"
long := [text=研究] [lemma=だ].

short := [text=研究].

final := [lemma=だ].

policy
  resolve all rank: [longest, start, end, pattern].
  admit @final terminal: {exact: true, anchor: sentence_end}.
end
"#;

fn run_overlaps(output: &Output) -> serde_json::Value {
    parse_jsonl(&output.stdout)
        .into_iter()
        .find(|record| record["type"] == "run")
        .expect("a run record")["data"]["overlaps"]
        .clone()
}

fn sorted<T: Ord>(mut values: Vec<T>) -> Vec<T> {
    values.sort();
    values
}

#[test]
fn overlaps_keep_skips_resolve_and_applies_the_other_statements() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(&fixture.patterns, RESOLVING_CATALOG).expect("write resolving catalog");

    let catalog = fixture.run(&["matches"]);
    assert_success(&catalog, "matches");
    assert_eq!(match_records(&catalog), [("long".to_owned(), 0, 2)]);
    assert_eq!(run_overlaps(&catalog), serde_json::Value::Null);

    let kept = fixture.run(&["matches", "--overlaps", "keep"]);
    assert_success(&kept, "matches --overlaps keep");
    assert_eq!(
        sorted(match_records(&kept)),
        [("long".to_owned(), 0, 2), ("short".to_owned(), 0, 1)]
    );
    assert_eq!(run_overlaps(&kept), "keep");

    let summary = fixture.run(&["summarize", "--overlaps", "keep"]);
    assert_success(&summary, "summarize --overlaps keep");
    assert_eq!(sorted(summary_names(&summary)), ["long", "short"]);
    assert_eq!(run_overlaps(&summary), "keep");

    let longest = fixture.run(&["matches", "--overlaps", "longest"]);
    assert_success(&longest, "matches --overlaps longest");
    assert_eq!(match_records(&longest), match_records(&catalog));
}

#[test]
fn overlaps_longest_resolves_a_catalog_that_declares_no_resolve() {
    let fixture = PreparedPolicyFixture::new();

    let longest = fixture.run(&["matches", "--overlaps", "longest"]);
    assert_success(&longest, "matches --overlaps longest");
    assert_eq!(match_records(&longest), [("published".to_owned(), 0, 1)]);
    assert_eq!(run_overlaps(&longest), "longest");

    let summary = fixture.run(&["summarize", "--overlaps", "longest"]);
    assert_success(&summary, "summarize --overlaps longest");
    assert_eq!(summary_names(&summary), ["published"]);
}

#[cfg(feature = "web")]
#[test]
fn link_prints_the_browser_link_for_the_query_and_reads_no_corpus() {
    let fixture = PreparedPolicyFixture::new();
    let source = std::fs::read_to_string(&fixture.patterns).expect("fixture catalog");
    let expected = lingrep_web::permalink::workbench_link(
        &source,
        "science",
        Some("@document.year >= 2010"),
        lingrep_core::fsm::policy_program::Overlaps::Keep,
        true,
    )
    .expect("a link");
    for (subcommand, no_compounds) in [
        ("matches", false),
        ("matches", true),
        ("summarize", false),
        ("summarize", true),
    ] {
        let mut command = lingrep_without_dictionary();
        command
            .args([
                subcommand,
                "--overlaps",
                "keep",
                "--where",
                "@document.year >= 2010",
            ])
            .args(["--link", "science=http://host.example/ling"])
            .arg("--patterns")
            .arg(&fixture.patterns)
            .args(["--corpus", "/nonexistent.lingcorpus"]);
        if no_compounds {
            command.arg("--no-compounds");
        }
        let output = command.output().expect("ling runs");
        assert_success(&output, subcommand);
        let compound_option = if no_compounds { "&d=0" } else { "" };
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("http://host.example/ling/{expected}{compound_option}\n")
        );
    }

    let mut command = lingrep_without_dictionary();
    let output = command
        .args(["matches", "--link", "science", "--patterns"])
        .arg(&fixture.patterns)
        .args(["--corpus", "/nonexistent.lingcorpus"])
        .output()
        .expect("ling runs");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--link takes NAME=URL"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn overlaps_is_rejected_with_raw_matches_and_with_a_written_table() {
    let fixture = PreparedPolicyFixture::new();
    let table = fixture.artifact.with_extension("table");
    let table = table.to_str().expect("a UTF-8 path");
    for arguments in [
        &["matches", "--raw-matches", "--overlaps", "keep"][..],
        &["summarize", "--overlaps", "keep", "--write-table", table],
    ] {
        let output = fixture.run(arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
    }
}

#[test]
fn evidence_preserves_authored_names_and_preselection_spans() {
    let fixture = PreparedPolicyFixture::new();
    let published = fixture.run(&["matches"]);
    assert_success(&published, "published");
    let events = parse_jsonl(&published.stdout);
    let renamed = events
        .iter()
        .find(|e| e["data"]["pattern"] == "published")
        .unwrap();
    assert_eq!(renamed["data"]["definition"], "trimmed");
    std::fs::write(&fixture.patterns, "a := 研究 | だ | 研究 だ [].").unwrap();
    let selected = fixture.run(&["matches", "--raw-matches"]);
    assert_success(&selected, "selected");
    assert_eq!(match_records(&selected), [("a".into(), 0, 3)]);
    let all = fixture.run(&["matches", "--raw-matches", "--candidates"]);
    assert_success(&all, "candidates");
    assert_eq!(
        match_records(&all),
        [("a".into(), 0, 1), ("a".into(), 0, 3), ("a".into(), 1, 2)]
    );
}

#[test]
fn successful_derivation_and_opportunity_counts() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(&fixture.patterns, "fragment noun := 研究. hit := (@noun | 犬) [lemma=${?x}] followed_by([upos=PUNCT]). unit := [] []. dep := (?<h> 研究) (?<d> だ) where $h -[+ *]-> $d.").unwrap();
    let out = fixture.run(&[
        "matches",
        "--raw-matches",
        "--witnesses",
        "--opportunities",
        "hit/unit",
    ]);
    assert_success(&out, "inspect");
    let events = parse_jsonl(&out.stdout);
    let hit = events
        .iter()
        .find(|e| e["data"]["pattern"] == "hit")
        .unwrap();
    let witnesses = hit["data"]["witnesses"].to_string();
    for label in ["@noun", "|", "?x", "だ", "followed_by"] {
        assert!(witnesses.contains(label), "{witnesses}");
    }
    let path = events
        .iter()
        .find(|e| e["data"]["pattern"] == "dep")
        .unwrap();
    let steps = path["data"]["witnesses"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["kind"] == "path")
        .collect::<Vec<_>>();
    assert_eq!(steps[0]["name"], "path.1.0");
    assert_eq!(steps[0]["span"]["start"], 1);
    assert_eq!(steps[1]["span"]["start"], 0);
    assert_eq!(hit["data"]["captures"], serde_json::json!([]));
    let assertion = hit["data"]["witnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["name"] == "followed_by")
        .unwrap();
    assert_eq!(assertion["span"], serde_json::json!({"start":2,"end":3}));
    let counts = &events.last().unwrap()["data"]["opportunities"];
    assert_eq!(counts["hits"], 1);
    assert_eq!(counts["eligible"], 2);
}

#[test]
fn witnesses_cover_intersection_operands_and_enhanced_intermediates() {
    let fixture = PreparedPolicyFixture::new();
    let input = fixture._directory.path().join("path.conllu");
    std::fs::write(&input,"# text = A B C\n1\tA\tA\tNOUN\t_\t_\t0\troot\t0:root\t_\n2\tB\tB\tNOUN\t_\t_\t1\tdep\t1:dep\t_\n3\tC\tC\tNOUN\t_\t_\t2\tdep\t2:dep\t_\n\n").unwrap();
    let artifact = fixture._directory.path().join("path.lingcorpus");
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--output"])
            .arg(&artifact)
            .arg(input)
            .output()
            .unwrap(),
        "build",
    );
    std::fs::write(&fixture.patterns,"fragment left := A. fragment right := []. both := @left & @right. path := (?<a> A) B (?<c> C) where $a -[enhanced + *]-> $c.").unwrap();
    let fixture = PreparedPolicyFixture {
        artifact,
        ..fixture
    };
    let out = fixture.run(&["matches", "--raw-matches", "--witnesses"]);
    assert_success(&out, "witnesses");
    let events = parse_jsonl(&out.stdout);
    let labels = |name: &str| {
        events
            .iter()
            .find(|e| e["data"]["pattern"] == name)
            .unwrap()["data"]["witnesses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                (
                    v["name"].as_str().unwrap(),
                    v["span"]["start"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(labels("both"), [("@left", 0), ("@right", 0)]);
    assert_eq!(
        labels("path"),
        [
            ("a", 0),
            ("c", 2),
            ("path.1.0", 2),
            ("path.1.1", 1),
            ("path.1.2", 0)
        ]
    );
}

#[test]
fn opportunities_count_distinct_units_under_shared_publication_names() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        r#"
output_name: "same"
a := 研究 | だ.
output_name: "same"
b := [upos=PUNCT].
unit := [] [].
"#,
    )
    .unwrap();
    let out = fixture.run(&["matches", "--opportunities", "a/unit"]);
    assert_success(&out, "opportunities");
    let events = parse_jsonl(&out.stdout);
    let names = events
        .iter()
        .filter(|e| e["data"]["pattern"] == "same")
        .map(|e| e["data"]["definition"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["a", "a", "b"]);
    assert_eq!(
        events.last().unwrap()["data"]["opportunities"],
        serde_json::json!({"hit":"a","unit":"unit","hits":2,"eligible":2})
    );
    for pair in ["same/unit", "a/missing", "a", "a/unit/extra", "/unit", "a/"] {
        let invalid = fixture.run(&["matches", "--opportunities", pair]);
        assert_eq!(invalid.status.code(), Some(2), "{pair}");
        assert!(invalid.stdout.is_empty(), "{pair}");
        assert!(
            String::from_utf8_lossy(&invalid.stderr)
                .contains("--opportunities needs two emitting definition names HIT/UNIT"),
            "{pair}"
        );
    }
}

#[test]
fn witness_words_and_capture_roles_are_independent() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        "p := (?<n> (研究 | 犬)) followed_by(だ). repeated := ([] | 犬){2}.",
    )
    .unwrap();
    let out = fixture.run(&["matches", "--raw-matches", "--witnesses", "--evidence"]);
    assert_success(&out, "witness evidence");
    let events = parse_jsonl(&out.stdout);
    let hit = |name: &str| {
        &events
            .iter()
            .find(|e| e["data"]["pattern"] == name)
            .unwrap()["data"]
    };
    let words = &hit("p")["evidence"]["words"];
    assert_eq!(words[0]["roles"], serde_json::json!(["n"]));
    assert_eq!(words[1]["text"], "だ");
    assert_eq!(hit("p")["witnesses"][0]["kind"], "branch");
    let source = std::fs::read_to_string(&fixture.patterns).unwrap();
    let location = &hit("p")["witnesses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["kind"] == "assertion")
        .unwrap()["source_span"];
    let start = location["start"].as_u64().unwrap() as usize;
    let end = location["end"].as_u64().unwrap() as usize;
    assert_eq!(source.get(start..end), Some("followed_by(だ)"));
    let repeated = hit("repeated")["witnesses"].as_array().unwrap();
    for kind in ["iteration", "branch"] {
        assert_eq!(repeated.iter().filter(|w| w["kind"] == kind).count(), 2);
    }
}

#[test]
fn distinct_histories_keep_only_the_selected_end_and_trace_local_assertions() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(&fixture.patterns,"p := (研究 | [] | 研究 だ) followed_by([]+). q := 研究 followed_by(だ []?). r := preceded_by([]+) [upos=PUNCT]. measured := (研究 | []) measure count(match.words[upos=NOUN]) as $n.").unwrap();
    let out = fixture.run(&["matches", "--raw-matches", "--witnesses", "--derivations"]);
    assert_success(&out, "derivations");
    let events = parse_jsonl(&out.stdout);
    let hits = |name: &str| {
        events
            .iter()
            .filter(|e| e["data"]["pattern"] == name && e["data"]["span"]["start"] == 0)
            .map(|e| &e["data"])
            .collect::<Vec<_>>()
    };
    assert_eq!(hits("p").len(), 1);
    assert_eq!(hits("measured").len(), 2);
    assert_eq!(hits("p")[0]["span"]["end"], 2);
    assert_eq!(
        hits("q")[0]["witnesses"][0]["span"],
        serde_json::json!({"start":1,"end":2})
    );
    let candidates = fixture.run(&[
        "matches",
        "--raw-matches",
        "--witnesses",
        "--derivations",
        "--candidates",
    ]);
    assert_success(&candidates, "all histories");
    let p = match_records(&candidates)
        .into_iter()
        .filter(|(name, start, end)| name == "p" && *start == 0 && *end == 1)
        .count();
    assert_eq!(p, 2);
}

#[test]
fn regular_path_witness_includes_revisited_nodes() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(
        &fixture.patterns,
        "dep := h:[text=研究] d:[text=だ] where $h -[path(. ^. .)]-> $d.",
    )
    .unwrap();
    let out = fixture.run(&["matches", "--raw-matches", "--witnesses"]);
    assert_success(&out, "path witness");
    let events = parse_jsonl(&out.stdout);
    let record = events
        .iter()
        .find(|e| e["data"]["pattern"] == "dep")
        .expect("dep");
    let starts = record["data"]["witnesses"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["kind"] == "path")
        .map(|w| w["span"]["start"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(starts, [1, 0, 1, 0]);
}

#[test]
fn raw_inspection_flags_preserve_the_cli_witness_requirement() {
    let fixture = PreparedPolicyFixture::new();
    std::fs::write(&fixture.patterns, "p := (研究 | [upos=NOUN] | 研究 だ).").unwrap();
    for candidates in [false, true] {
        for witnesses in [false, true] {
            for derivations in [false, true] {
                let mut args = vec!["matches", "--raw-matches"];
                if candidates {
                    args.push("--candidates");
                }
                if witnesses {
                    args.push("--witnesses");
                }
                if derivations {
                    args.push("--derivations");
                }
                let output = fixture.run(&args);
                if derivations && !witnesses {
                    assert_eq!(output.status.code(), Some(2));
                    assert!(String::from_utf8_lossy(&output.stderr).contains("--witnesses"));
                    continue;
                }
                assert_success(&output, "raw inspection");
                let mut expected = vec![("p".into(), 0, 2)];
                if candidates {
                    expected.insert(0, ("p".into(), 0, 1));
                    if derivations {
                        expected.insert(0, ("p".into(), 0, 1));
                    }
                }
                assert_eq!(match_records(&output), expected, "{args:?}");
                for event in parse_jsonl(&output.stdout)
                    .iter()
                    .filter(|event| event["type"] == "match")
                {
                    assert_eq!(
                        event["data"]["witnesses"]
                            .as_array()
                            .is_some_and(|w| !w.is_empty()),
                        witnesses,
                        "{args:?}"
                    );
                }
            }
        }
    }
}
