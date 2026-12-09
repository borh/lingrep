#![allow(clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Output;

use crate::support::{assert_success, lingrep, lingrep_without_dictionary};
use lingrep_core::testing::MiniDictionary;

#[test]
fn static_report_keeps_admitted_tokens_and_publishes_only_selected_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("private-source.jsonl");
    fs::write(
        &input,
        concat!(
            "{\"text\":\"猫<script>。猫。\",\"metadata\":{\"private\":\"private-marker\",\"year\":2001}}\n",
            "{\"text\":\"犬。\",\"metadata\":{\"year\":2001}}\n",
        ),
    )
    .unwrap();
    let dictionary = MiniDictionary::new();
    let corpus = dir.path().join("fixture.lingcorpus");
    assert_success(
        &lingrep()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .arg("--output")
            .arg(&corpus)
            .arg(input)
            .output()
            .unwrap(),
    );

    let query = |command, flags: &[&str]| {
        let output = lingrep_without_dictionary()
            .args(["--json", command, "--corpus"])
            .arg(&corpus)
            .args(["--pattern", "cat := [text=猫]."])
            .args(flags)
            .output()
            .unwrap();
        assert_success(&output);
        output.stdout
    };
    let summary = dir.path().join("summary.jsonl");
    let summary_bytes = query("summarize", &["--by-document", "--top", "1"]);
    fs::write(&summary, &summary_bytes).unwrap();
    let events = crate::support::parse_jsonl(&summary_bytes);
    let tokens: u64 = events
        .iter()
        .filter(|record| record["type"] == "document")
        .map(|record| record["data"]["tokens_admitted"].as_u64().unwrap())
        .sum();
    let analysis = events[0]["data"]["analysis_identity"].as_str().unwrap();

    let examples = dir.path().join("matches.jsonl");
    fs::write(
        &examples,
        query(
            "matches",
            &[
                "--evidence",
                "--limit",
                "1",
                "--source-metadata",
                "@document.private",
            ],
        ),
    )
    .unwrap();

    let render = |summary: &Path, examples: Option<&Path>, output: &Path| -> Output {
        let mut command = lingrep_without_dictionary();
        command
            .args(["report", "render"])
            .arg(summary)
            .arg("--output")
            .arg(output);
        if let Some(examples) = examples {
            command.arg("--examples").arg(examples);
        }
        command.output().unwrap()
    };

    let aggregate = dir.path().join("aggregate.html");
    assert_success(&render(&summary, None, &aggregate));
    let aggregate_html = fs::read_to_string(&aggregate).unwrap();
    assert!(aggregate_html.contains(&format!("<dt>Admitted tokens</dt><dd>{tokens}</dd>")));
    assert!(aggregate_html.contains(analysis));
    assert!(aggregate_html.contains("<dt>Rank limit per partition</dt><dd>1</dd>"));
    assert!(!aggregate_html.contains("Concordance examples"));

    let report = dir.path().join("report.html");
    assert_success(&render(&summary, Some(&examples), &report));
    let html = fs::read_to_string(&report).unwrap();
    assert!(html.starts_with(aggregate_html.split_once("</main>").unwrap().0));
    assert!(html.contains("Stopped at the match limit"));
    assert!(html.contains("&lt;"), "{html}");
    for excluded in ["<script>", "private-source.jsonl", "private-marker"] {
        assert!(!html.contains(excluded), "{excluded}");
    }

    let incomplete = dir.path().join("incomplete.jsonl");
    let end = summary_bytes[..summary_bytes.len() - 1]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .unwrap();
    fs::write(&incomplete, &summary_bytes[..=end]).unwrap();
    let filtered = dir.path().join("filtered.jsonl");
    let retained: Vec<_> = events
        .iter()
        .filter(|event| event["type"] != "summary")
        .map(serde_json::Value::to_string)
        .collect();
    fs::write(&filtered, retained.join("\n") + "\n").unwrap();
    let mismatched = dir.path().join("other-scope.jsonl");
    fs::write(
        &mismatched,
        query(
            "matches",
            &["--evidence", "--where", "@document.year = 2001"],
        ),
    )
    .unwrap();

    let destination = dir.path().join("rejected.html");
    for (input, evidence, expected) in [
        (incomplete.as_path(), None, "complete"),
        (filtered.as_path(), None, "result rows"),
        (summary.as_path(), Some(mismatched.as_path()), "scope"),
    ] {
        let failure = render(input, evidence, &destination);
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains(expected));
        assert!(!destination.exists());
    }
    assert!(!render(&summary, None, &report).status.success());
    assert_eq!(fs::read_to_string(&report).unwrap(), html);
}
