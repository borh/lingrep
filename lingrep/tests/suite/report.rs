#![allow(clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Output;

use crate::support::{assert_success, lingrep, lingrep_without_dictionary};
use lingrep_core::testing::MiniDictionary;
use serde_json::Value;

fn render_report(summary: &Path, examples: Option<&Path>, output: &Path) -> Output {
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
}

fn write_events<'a>(path: &Path, events: impl IntoIterator<Item = &'a Value>) {
    let lines: Vec<_> = events.into_iter().map(Value::to_string).collect();
    fs::write(path, lines.join("\n") + "\n").unwrap();
}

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

    let aggregate = dir.path().join("aggregate.html");
    assert_success(&render_report(&summary, None, &aggregate));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode(&aggregate), mode(&summary));
    }
    let aggregate_html = fs::read_to_string(&aggregate).unwrap();
    assert!(aggregate_html.contains(&format!("<dt>Admitted tokens</dt><dd>{tokens}</dd>")));
    assert!(aggregate_html.contains(analysis));
    assert!(aggregate_html.contains("<dt>Rank limit per partition</dt><dd>1</dd>"));
    assert!(!aggregate_html.contains("Concordance examples"));

    let report = dir.path().join("report.html");
    assert_success(&render_report(&summary, Some(&examples), &report));
    let html = fs::read_to_string(&report).unwrap();
    assert!(
        html.starts_with(
            aggregate_html
                .split_once("<section id=\"reproduce\">")
                .unwrap()
                .0
        )
    );
    assert_eq!(
        report_command(&aggregate_html),
        "ling report render summary.jsonl --output regenerated.html"
    );
    assert_eq!(
        report_command(&html),
        "ling report render summary.jsonl --examples examples.jsonl --output regenerated.html"
    );
    assert!(html.contains("Stopped at the match limit"));
    assert!(
        html.contains("<td lang=\"ja\">猫</td><td lang=\"ja\">猫&lt;script&gt;。</td>"),
        "{html}"
    );
    assert!(!html.contains("<span lang"), "{html}");
    let widths = dir.path().join("widths.jsonl");
    fs::write(&widths, query("summarize", &["--by-token-width"])).unwrap();
    let by_width = dir.path().join("widths.html");
    assert_success(&render_report(&widths, None, &by_width));
    let by_width = fs::read_to_string(by_width).unwrap();
    assert!(
        by_width.contains("<td><span lang=\"ja\">猫</span> (1 tokens)</td>"),
        "{by_width}"
    );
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
    write_events(
        &filtered,
        events.iter().filter(|event| event["type"] != "summary"),
    );
    let mut duplicate = events.clone();
    let positions: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| (event["type"] == "document").then_some(index))
        .collect();
    assert_eq!(positions.len(), 2);
    duplicate[positions[1]] = duplicate[positions[0]].clone();
    let duplicate_path = dir.path().join("duplicate-document.jsonl");
    write_events(&duplicate_path, &duplicate);
    let mut admissions = events.clone();
    admissions[positions[0]]["data"]["sentences_admitted"] = 99.into();
    let admissions_path = dir.path().join("wrong-admissions.jsonl");
    write_events(&admissions_path, &admissions);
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
        (duplicate_path.as_path(), None, "document IDs must increase"),
        (
            admissions_path.as_path(),
            None,
            "document admissions disagree",
        ),
        (summary.as_path(), Some(mismatched.as_path()), "scope"),
    ] {
        let failure = render_report(input, evidence, &destination);
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains(expected));
        assert!(!destination.exists());
    }
    assert!(!render_report(&summary, None, &report).status.success());
    assert_eq!(fs::read_to_string(&report).unwrap(), html);
}

fn report_command(html: &str) -> &str {
    html.split_once("<pre><code>")
        .unwrap()
        .1
        .split_once("</code></pre>")
        .unwrap()
        .0
}

#[test]
fn report_renders_a_sampled_summary_that_omits_documents_without_sampled_sentences() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("source.jsonl");
    fs::write(&input, "{\"text\":\"猫。猫。\"}\n{\"text\":\"猫。\"}\n").unwrap();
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
    let sampled = (0..32)
        .map(|seed| {
            let output = lingrep_without_dictionary()
                .args(["--json", "summarize", "--by-document", "--corpus"])
                .arg(&corpus)
                .args(["--pattern", "cat := [text=猫].", "--sample", "0.5"])
                .args(["--sample-seed", &seed.to_string()])
                .output()
                .unwrap();
            assert_success(&output);
            output.stdout
        })
        .find(|summary| {
            let events = crate::support::parse_jsonl(summary);
            let documents = events
                .iter()
                .filter(|event| event["type"] == "document")
                .count();
            let complete = events.last().unwrap();
            documents == 1 && complete["data"]["counters"]["documents_admitted"] == 2
        })
        .expect("a seed samples sentences from one of the two admitted documents");
    let summary = dir.path().join("summary.jsonl");
    fs::write(&summary, sampled).unwrap();

    let report = dir.path().join("report.html");
    assert_success(&render_report(&summary, None, &report));
    let html = fs::read_to_string(&report).unwrap();
    assert!(html.contains("<dt>Admitted documents</dt><dd>2</dd>"));
    assert!(html.contains("<dt>Sample</dt>"));
}

#[test]
fn report_build_rejects_unsupported_grouping_before_opening_the_corpus() {
    let dir = tempfile::tempdir().unwrap();
    let question = dir.path().join("question.json");
    let output = dir.path().join("report.html");
    for group_by in [
        serde_json::json!({"kind": "section"}),
        serde_json::json!({"kind": "metadata", "key": "@document.author"}),
        serde_json::json!({"kind": "window", "sentences": 10}),
    ] {
        fs::write(
            &question,
            serde_json::json!({
                "format": "lingrep.question/v2", "catalog": {"source": "p := []."},
                "corpus": {"name": "absent", "analysis": "a".repeat(64)}, "group_by": group_by,
            })
            .to_string(),
        )
        .unwrap();
        let failure = lingrep_without_dictionary()
            .args(["report", "build"])
            .arg(&question)
            .arg("--corpus")
            .arg(dir.path().join("absent.lingcorpus"))
            .arg("--output")
            .arg(&output)
            .output()
            .unwrap();
        assert_eq!(failure.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&failure.stderr)
                .contains("corpus or per-document frequency summary")
        );
        assert!(!output.exists());
    }
}

#[test]
fn report_build_rejects_a_catalog_it_cannot_run_before_opening_the_corpus() {
    let dir = tempfile::tempdir().unwrap();
    let question = dir.path().join("question.json");
    let output = dir.path().join("report.html");
    for (source, expected) in [
        ("p := [upos=NOUN", "error[Syntax]"),
        (
            "p := [lemma near 猫 >= 0.9].",
            "pin the word-vector digest in the question",
        ),
    ] {
        fs::write(
            &question,
            serde_json::json!({
                "format": "lingrep.question/v2", "catalog": {"source": source},
                "corpus": {"name": "absent", "analysis": "a".repeat(64)},
            })
            .to_string(),
        )
        .unwrap();
        let failure = lingrep_without_dictionary()
            .env_remove("LINGREP_VECTORS_PATH")
            .args(["report", "build"])
            .arg(&question)
            .arg("--corpus")
            .arg(dir.path().join("absent.lingcorpus"))
            .arg("--output")
            .arg(&output)
            .output()
            .unwrap();
        assert_eq!(failure.status.code(), Some(2));
        let stderr = String::from_utf8_lossy(&failure.stderr);
        assert!(stderr.contains(expected), "{stderr}");
        assert!(!stderr.contains("absent.lingcorpus"), "{stderr}");
        assert!(!output.exists());
    }
}

#[cfg(unix)]
#[test]
fn copied_report_build_command_recomputes_pinned_rows_and_examples() {
    let dir = tempfile::tempdir().unwrap();
    let registry = dir.path().join("registry");
    let run = |args: &[&str]| {
        lingrep_without_dictionary()
            .current_dir(dir.path())
            .env("LINGREP_CORPUS_HOME", &registry)
            .args(args)
            .output()
            .unwrap()
    };
    fs::write(
        dir.path().join("works.conllu"),
        "# text = 猫\n1\t猫\t猫\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
    )
    .unwrap();
    assert_success(&run(&[
        "corpus",
        "build",
        "--output",
        "private.lingcorpus",
        "works.conllu",
    ]));
    let scan = run(&[
        "--json",
        "matches",
        "--corpus",
        "private.lingcorpus",
        "--pattern",
        "cat := [].",
    ]);
    assert_success(&scan);
    let events = crate::support::parse_jsonl(&scan.stdout);
    let identity = &events[0]["data"]["analysis_identity"];
    let question = serde_json::json!({
        "format": "lingrep.question/v2",
        "corpus": {"name": "works", "analysis": identity, "document": 0},
        "catalog": {"source": "cat := [text=猫].", "pattern": "cat"},
        "group_by": {"kind": "document"},
    });
    fs::write(
        dir.path().join("private-question.json"),
        question.to_string(),
    )
    .unwrap();
    assert_success(&run(&[
        "report",
        "build",
        "private-question.json",
        "--corpus",
        "private.lingcorpus",
        "--top",
        "1",
        "--example-limit",
        "1",
        "--output",
        "study.html",
    ]));
    let html = fs::read_to_string(dir.path().join("study.html")).unwrap();
    assert!(html.contains("<dt>Selected pattern</dt><dd>cat</dd>"));
    assert!(html.contains("<td lang=\"und\">猫</td><td>0</td><td>1</td><td>1</td>"));
    assert!(html.contains("Concordance examples"));
    assert!(!html.contains("private-question.json"));
    assert!(!html.contains("private.lingcorpus"));

    let mut scoped = question.clone();
    scoped["corpus"]["document"].take();
    scoped["where"] = "@document.year = 2001".into();
    fs::write(dir.path().join("scoped.json"), scoped.to_string()).unwrap();
    let warned = run(&[
        "report",
        "build",
        "scoped.json",
        "--corpus",
        "private.lingcorpus",
        "--example-limit",
        "1",
        "--output",
        "scoped.html",
    ]);
    assert_success(&warned);
    let diagnostics = String::from_utf8(warned.stderr).unwrap();
    assert_eq!(
        diagnostics
            .matches("warning[scope_field_unavailable]")
            .count(),
        1,
        "{diagnostics}"
    );
    assert!(!diagnostics.contains("lingrep.diagnostic"), "{diagnostics}");
    let direct = run(&[
        "summarize",
        "--corpus",
        "private.lingcorpus",
        "--pattern",
        "cat := [].",
        "--where",
        "@document.year = 2001",
    ]);
    assert_success(&direct);
    assert_eq!(diagnostics, String::from_utf8(direct.stderr).unwrap());

    fs::write(dir.path().join("question.json"), question.to_string()).unwrap();
    fs::rename(
        dir.path().join("private.lingcorpus"),
        dir.path().join("corpus.lingcorpus"),
    )
    .unwrap();
    let binary = crate::support::lingrep_binary_path();
    let path = std::env::join_paths(
        std::iter::once(binary.parent().unwrap().to_path_buf()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )),
    )
    .unwrap();
    assert_success(
        &std::process::Command::new("sh")
            .current_dir(dir.path())
            .env("PATH", path)
            .env("LINGREP_CORPUS_HOME", registry)
            .args(["-ec", report_command(&html)])
            .output()
            .unwrap(),
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("regenerated.html")).unwrap(),
        html
    );
}

#[test]
fn report_pairs_only_runs_with_recorded_matching_selections() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("works.conllu");
    fs::write(
        &input,
        concat!(
            "# newdoc id = first\n# text = 猫\n1\t猫\t猫\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
            "# newdoc id = second\n# text = 犬\n1\t犬\t犬\tNOUN\t_\t_\t0\troot\t_\t_\n\n",
        ),
    )
    .unwrap();
    let corpus = dir.path().join("works.lingcorpus");
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--output"])
            .arg(&corpus)
            .arg(input)
            .output()
            .unwrap(),
    );
    let source = "cat := [text=猫].\ndog := [text=犬].\n";
    let catalog = dir.path().join("works.lx");
    fs::write(&catalog, source).unwrap();
    let query = |flags: &[&str]| {
        let output = lingrep_without_dictionary()
            .arg("--json")
            .args(flags)
            .arg("--corpus")
            .arg(&corpus)
            .arg("--patterns")
            .arg(&catalog)
            .output()
            .unwrap();
        assert_success(&output);
        output.stdout
    };
    let corpus_summary = query(&["summarize"]);
    let run = &crate::support::parse_jsonl(&corpus_summary)[0];
    let analysis = run["data"]["analysis_identity"].as_str().unwrap();
    let question_path = dir.path().join("question.json");
    let ask = |document: Option<u64>, pattern: Option<&str>, summarize: bool| {
        let mut question = serde_json::json!({
            "format": "lingrep.question/v2",
            "corpus": {"name": "works", "analysis": analysis},
            "catalog": {"source": source}
        });
        if let Some(document) = document {
            question["corpus"]["document"] = document.into();
        }
        if let Some(pattern) = pattern {
            question["catalog"]["pattern"] = pattern.into();
            question["overlaps"] = "longest".into();
        }
        fs::write(&question_path, question.to_string()).unwrap();
        let mut command = lingrep_without_dictionary();
        command
            .args(["--json", "question", "run"])
            .arg(&question_path)
            .arg("--corpus")
            .arg(&corpus);
        if summarize {
            command.arg("--summarize");
        } else {
            command.args(["--", "--evidence"]);
        }
        let output = command.output().unwrap();
        assert_success(&output);
        output.stdout
    };

    let summary = dir.path().join("summary.jsonl");
    let examples = dir.path().join("examples.jsonl");
    let rejected_path = dir.path().join("rejected.html");
    for (aggregate, concordance, diagnostic) in [
        (
            corpus_summary.clone(),
            query(&["matches", "--raw-matches", "--evidence"]),
            "catalog policy",
        ),
        (
            ask(Some(0), None, true),
            ask(Some(1), None, false),
            "selected document",
        ),
        (
            ask(None, Some("cat"), true),
            ask(None, Some("dog"), false),
            "selected pattern",
        ),
    ] {
        fs::write(&summary, aggregate).unwrap();
        fs::write(&examples, concordance).unwrap();
        let result = render_report(&summary, Some(&examples), &rejected_path);
        assert_eq!(result.status.code(), Some(2), "{diagnostic}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(diagnostic));
        assert!(!rejected_path.exists());
    }

    fs::write(&summary, ask(Some(0), Some("cat"), true)).unwrap();
    fs::write(&examples, ask(Some(0), Some("cat"), false)).unwrap();
    let accepted = dir.path().join("selected.html");
    assert_success(&render_report(&summary, Some(&examples), &accepted));
    let html = fs::read_to_string(accepted).unwrap();
    assert!(html.contains("<dt>Scope</dt><dd>Document 0</dd>"));
    assert!(html.contains("<dt>Selected pattern</dt><dd>cat</dd>"));

    let mut legacy = crate::support::parse_jsonl(&corpus_summary);
    legacy[0]["data"]
        .as_object_mut()
        .unwrap()
        .remove("selection");
    write_events(&summary, &legacy);
    let result = render_report(&summary, Some(&examples), &rejected_path);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("rerun"));
    assert!(!rejected_path.exists());
    assert_success(&render_report(
        &summary,
        None,
        &dir.path().join("legacy.html"),
    ));
}

#[test]
fn report_warns_above_fifty_thousand_frequency_rows() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("words.conllu");
    let mut conllu = String::new();
    for word in 0..50_001 {
        conllu.push_str(&format!(
            "1\tw{word}\tw{word}\tNOUN\t_\t_\t0\troot\t_\t_\n\n"
        ));
    }
    fs::write(&input, conllu).unwrap();
    let corpus = dir.path().join("words.lingcorpus");
    assert_success(
        &lingrep_without_dictionary()
            .args(["corpus", "build", "--output"])
            .arg(&corpus)
            .arg(input)
            .output()
            .unwrap(),
    );
    let render = |name: &str, flags: &[&str]| {
        let summary = dir.path().join(format!("{name}.jsonl"));
        let output = lingrep_without_dictionary()
            .args(["--json", "summarize", "--corpus"])
            .arg(&corpus)
            .args(["--pattern", "word := [upos=NOUN]."])
            .args(flags)
            .output()
            .unwrap();
        assert_success(&output);
        fs::write(&summary, output.stdout).unwrap();
        let rendered = render_report(&summary, None, &dir.path().join(format!("{name}.html")));
        assert_success(&rendered);
        String::from_utf8(rendered.stderr).unwrap()
    };
    assert_eq!(render("bounded", &["--top", "50000"]), "");
    assert_eq!(
        render("unbounded", &[]),
        "warning[large_report]: the report has 50001 frequency rows; browsers load a report over \
         50000 rows slowly. Lower --top to shorten it.\n"
    );
}
