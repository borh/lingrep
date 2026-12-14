// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

use std::process::{Command, Output, Stdio};

use lingrep_core::testing::MiniDictionary;
use serde_json::Value;

use crate::support::{lingrep, parse_jsonl};

fn script() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("examples/gravity.py")
}

fn gravity(input: &[u8], args: &[&str]) -> Output {
    run_example("gravity.py", input, args)
}

fn run_example(program: &str, input: &[u8], args: &[&str]) -> Output {
    let mut child = Command::new("python3")
        .arg(script().with_file_name(program))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), input).unwrap();
    child.wait_with_output().unwrap()
}

fn synthetic_matches(sentences: &[&[&str]]) -> Vec<u8> {
    let schema = "lingrep.query/v2";
    let mut events = vec![serde_json::json!({
        "schema": schema,
        "type": "run",
        "data": {"mode": "matches"}
    })];
    for (ordinal, sentence) in sentences.iter().enumerate() {
        let tokens = sentence
            .iter()
            .enumerate()
            .map(|(index, text)| serde_json::json!({"index": index, "attributes": {"text": text}}))
            .collect::<Vec<_>>();
        events.push(serde_json::json!({
            "schema": schema,
            "type": "match",
            "data": {"corpus_sentence_ordinal": ordinal, "tokens": tokens}
        }));
    }
    events.push(serde_json::json!({
        "schema": schema,
        "type": "complete",
        "data": {"coverage": "full", "termination": "eof"}
    }));
    events
        .into_iter()
        .flat_map(|event| format!("{event}\n").into_bytes())
        .collect()
}

fn score(row: &Value) -> f64 {
    row["score"].as_f64().unwrap()
}

#[test]
fn pattern_match_spans_feed_adjacent_pair_gravity() {
    let dictionary = MiniDictionary::new();
    let matches = lingrep()
        .args(["--json", "matches", "--dict-path"])
        .arg(dictionary.path())
        .args(["--pattern", "[text=猫] | [text=犬].", "--context", "0", "-"])
        .write_stdin("猫と犬。\n猫と犬。\n")
        .output()
        .unwrap();
    assert!(
        matches.status.success(),
        "{}",
        String::from_utf8_lossy(&matches.stderr)
    );

    let output = gravity(&matches.stdout, &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = parse_jsonl(&output.stdout);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["left"], "猫");
    assert_eq!(rows[0]["right"], "犬");
    assert_eq!(rows[0]["count"], 2);
    assert_eq!(score(&rows[0]), 0.0);
}

#[test]
fn gravity_uses_the_base_two_log_formula_and_lexical_pair_order() {
    let output = gravity(&synthetic_matches(&[&["a", "b", "c"], &["a", "b"]]), &[]);
    assert!(output.status.success());
    let rows = parse_jsonl(&output.stdout);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0]["left"].as_str(), rows[0]["right"].as_str()),
        (Some("a"), Some("b"))
    );
    assert_eq!(rows[0]["count"], 2);
    assert_eq!(score(&rows[0]), 0.0);
    assert_eq!(
        (rows[1]["left"].as_str(), rows[1]["right"].as_str()),
        (Some("b"), Some("c"))
    );
    assert_eq!(rows[1]["count"], 1);
    assert_eq!(score(&rows[1]), -1.0);
}

#[test]
fn gravity_rejects_an_incomplete_upstream_run_without_output() {
    let output = gravity(
        b"{\"schema\":\"lingrep.query/v2\",\"type\":\"run\",\"data\":{\"mode\":\"matches\"}}\n",
        &[],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("complete event"));
    assert!(output.stdout.is_empty());
}

#[test]
fn gravity_rejects_tokenize_output() {
    let output = gravity(
        b"{\"schema\":\"lingrep.tokenize/v1\",\"type\":\"run\",\"data\":{}}\n",
        &[],
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("query/v2"));
    assert!(output.stdout.is_empty());
}

#[test]
fn gravity_rejects_retired_analysis_options() {
    let output = gravity(&synthetic_matches(&[]), &["--threshold", "5.5"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unrecognized arguments"));
    assert!(output.stdout.is_empty());
}

#[test]
fn gravity_rejects_retention_after_a_full_scan() {
    let events = String::from_utf8(synthetic_matches(&[&["A", "B"]])).unwrap();
    for input in [
        events.replace(
            "\"coverage\":\"full\"",
            "\"coverage\":\"full\",\"retained_matches\":{\"seen\":2,\"retained\":1}",
        ),
        events.replace("\"mode\":\"matches\"", "\"mode\":\"matches\",\"sample\":{}"),
    ] {
        let output = gravity(input.as_bytes(), &[]);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn selected_neighbors_agree_across_summaries_and_overlapping_spans() {
    let input = "1\ta\ta\tNOUN\t_\t_\t0\troot\t_\t_
2\tx\tx\tPART\t_\t_\t1\tcase\t_\t_
3\tb\tb\tNOUN\t_\t_\t1\tdep\t_\t_
4\ta\ta\tNOUN\t_\t_\t1\tdep\t_\t_
5\ta\ta\tNOUN\t_\t_\t1\tdep\t_\t_

1\ta\ta\tNOUN\t_\t_\t0\troot\t_\t_

";
    let summary = |top| {
        let result = lingrep()
            .args([
                "--json",
                "summarize",
                "--input-format",
                "conllu",
                "--top",
                top,
                "--patterns",
            ])
            .arg(script().with_extension("lx"))
            .arg("-")
            .write_stdin(input)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    let data = summary("all");
    let output = gravity(&data, &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut events = parse_jsonl(&synthetic_matches(&[&["a", "b", "a", "a"], &["a"]]));
    events.insert(2, events[1].clone());
    events[1]["data"]["tokens"]
        .as_array_mut()
        .unwrap()
        .truncate(2);
    let spans = events
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    assert_eq!(output.stdout, gravity(spans.as_bytes(), &[]).stdout);
    let rows = parse_jsonl(&output.stdout);
    assert_eq!(rows.len(), 3);
    assert_eq!(score(&rows[0]), -2.0);
    assert_eq!(score(&rows[1]), -1.0);
    assert_eq!(score(&rows[2]), -1.0);
    let partial = gravity(&summary("1"), &[]);
    assert!(!partial.status.success());
    assert!(partial.stdout.is_empty());

    let query = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        query.path(),
        "SELECT pattern, sum(n) AS total FROM counts GROUP BY pattern ORDER BY pattern",
    )
    .unwrap();
    let totals = run_example("aggregate.py", &data, &[query.path().to_str().unwrap()]);
    assert!(
        totals.status.success(),
        "{}",
        String::from_utf8_lossy(&totals.stderr)
    );
    assert_eq!(
        parse_jsonl(&totals.stdout),
        vec![
            serde_json::json!({"pattern":"pair","total":3}),
            serde_json::json!({"pattern":"word","total":5})
        ]
    );
}

#[test]
fn repeated_pairs_and_singletons_have_distinct_roles() {
    let input = synthetic_matches(&[&["a", "a", "a"], &["b", "a", "c"], &["b", "a"], &["b"]]);
    let output = gravity(&input, &[]);
    let rows = parse_jsonl(&output.stdout);
    assert_eq!(rows.len(), 3);
    // Five a tokens have two distinct followers and two distinct predecessors.
    for (row, (x, y, n, ratio)) in rows.iter().zip([
        ("a", "a", 2, 16.0_f64 / 25.0),
        ("a", "c", 1, 2.0 / 5.0),
        ("b", "a", 2, 8.0 / 15.0),
    ]) {
        assert_eq!(row["left"], x);
        assert_eq!(row["right"], y);
        assert_eq!(row["count"], n);
        assert!((score(row) - ratio.log2()).abs() < 1e-12);
    }
}

#[test]
fn malformed_or_inconsistent_counts_never_produce_scores() {
    let stream = r#"{"schema":"lingrep.query/v2","type":"run","data":{"mode":"summarize"}}
{"schema":"lingrep.query/v2","type":"summary","data":{"pattern":"word","group":{"kind":"key","fields":[{"kind":"scalar","name":"text","value":"x"}]},"count":3}}
{"schema":"lingrep.query/v2","type":"summary","data":{"pattern":"pair","group":{"kind":"key","fields":[{"kind":"scalar","name":"$l.text","value":"x"},{"kind":"scalar","name":"$r.text","value":"x"}]},"count":2}}
{"schema":"lingrep.query/v2","type":"complete","data":{"coverage":"full","termination":"eof","counters":{"matches_found":5,"records_emitted":2}}}
"#;
    assert!(gravity(stream.as_bytes(), &[]).status.success());
    for invalid in [
        stream.replace("\"counters\":{", "\"counters\":null,\"other\":{"),
        stream.replace("$l.text", "$r.text"),
        stream.replace("matches_found\":5", "matches_found\":6"),
        stream.replace("records_emitted\":2", "records_emitted\":3"),
        stream
            .replace("count\":2", "count\":4")
            .replace("found\":5", "found\":7"),
        stream.replacen("value\":\"x", "value\":\"y", 1),
    ] {
        let output = gravity(invalid.as_bytes(), &[]);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}
