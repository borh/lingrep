//! `ling question run` answers a saved question like the command it stands for.

// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

use crate::support::{assert_success, lingrep};
use lingrep_core::testing::MiniDictionary;
use std::fs;

const SOURCE: &str = "pattern animal := [text in {猫, 犬}].";

fn match_records(stdout: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter(|line| line.contains("\"type\":\"match\""))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_question_is_answered_like_its_command_and_only_for_the_analysis_it_names() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n").unwrap();
    let build = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args([
            "--json",
            "corpus",
            "build",
            "--name",
            "animals",
            "--dict-path",
        ])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    let built = String::from_utf8(build.stdout).unwrap();
    let analysis = built
        .split(".a1.")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .unwrap_or_else(|| panic!("no canonical artifact name in {built}"));

    let file = directory.path().join("question.json");
    let ask = |document: serde_json::Value| {
        fs::write(&file, document.to_string()).unwrap();
        lingrep()
            .env("LINGREP_CORPUS_HOME", &store)
            .args(["--json", "question", "run"])
            .arg(&file)
            .args(["--", "--limit", "all"])
            .output()
            .unwrap()
    };
    let question = serde_json::json!({
        "format": "lingrep.question/v2",
        "catalog": {"source": SOURCE},
        "corpus": {"name": "animals", "analysis": analysis},
    });

    let direct = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["--json", "matches", "--limit", "all", "--pattern", SOURCE])
        .args(["--corpus", "animals"])
        .output()
        .unwrap();
    assert_success(&direct);
    let expected = match_records(&direct.stdout);
    assert_eq!(expected.len(), 2);

    let answered = ask(question.clone());
    assert_success(&answered);
    assert_eq!(match_records(&answered.stdout), expected);

    let saved_by_the_question_ui = ask(serde_json::json!({
        "format": "lingrep.question/v1", "question": "", "source": SOURCE,
        "corpus": "animals", "analysis": analysis, "where": "", "view": "{}", "lines": 20,
    }));
    assert_success(&saved_by_the_question_ui);
    assert_eq!(match_records(&saved_by_the_question_ui.stdout), expected);

    for (field, limited) in [
        (
            "catalog.pattern",
            serde_json::json!({"catalog": {"source": SOURCE, "pattern": "animal"}}),
        ),
        (
            "corpus.document",
            serde_json::json!({"corpus": {"name": "animals", "document": 0}}),
        ),
        (
            "vectors_blake3",
            serde_json::json!({"vectors_blake3": "a".repeat(64)}),
        ),
    ] {
        let mut document = question.clone();
        document
            .as_object_mut()
            .unwrap()
            .extend(limited.as_object().unwrap().clone());
        let rejected = ask(document);
        assert!(!rejected.status.success());
        assert!(match_records(&rejected.stdout).is_empty());
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains(field), "{stderr}");
    }

    fs::write(&root, "猫。\n犬。\n猫と犬。\n").unwrap();
    let changed = ask(question);
    assert!(!changed.status.success());
    assert!(match_records(&changed.stdout).is_empty());
    let stderr = String::from_utf8_lossy(&changed.stderr);
    assert!(stderr.contains(analysis), "{stderr}");
}

/// Sampling, exclusions and grouping are part of what is asked: each gives the
/// answer of the command option it stands for.
#[test]
fn sample_exclusions_and_grouping_answer_like_their_options() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n猫と犬。\n犬と猫。\n猫。\n犬。\n").unwrap();
    let ling = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store).arg("--json");
        command
    };
    let build = ling()
        .args(["corpus", "build", "--name", "animals", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    let built = String::from_utf8(build.stdout).unwrap();
    let analysis = built
        .split(".a1.")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .unwrap()
        .to_owned();

    let file = directory.path().join("question.json");
    let ask = |extra: serde_json::Value, options: &[&str]| {
        let mut document = serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": SOURCE},
            "corpus": {"name": "animals", "analysis": analysis},
        });
        for (key, value) in extra.as_object().unwrap() {
            document[key.as_str()] = value.clone();
        }
        fs::write(&file, document.to_string()).unwrap();
        let output = ling()
            .args(["question", "run"])
            .arg(&file)
            .arg("--")
            .args(options)
            .output()
            .unwrap();
        assert_success(&output);
        output.stdout
    };
    let direct = |command: &str, options: &[&str]| {
        let output = ling()
            .args([command, "--pattern", SOURCE])
            .args(["--corpus", "animals"])
            .args(options)
            .output()
            .unwrap();
        assert_success(&output);
        output.stdout
    };

    let sampled = ask(
        serde_json::json!({"sample": {"rate_per_million": 500_000, "seed": 7}}),
        &["--limit", "all"],
    );
    assert_eq!(
        match_records(&sampled),
        match_records(&direct(
            "matches",
            &["--sample", "0.5", "--sample-seed", "7"]
        ))
    );

    let all = match_records(&direct("matches", &["--limit", "all"]));
    let excluded = match_records(&ask(
        serde_json::json!({"exclude_sentences": [0, 2]}),
        &["--limit", "all"],
    ));
    assert_eq!(all.len(), 8);
    assert_eq!(
        excluded.len(),
        5,
        "sentences 0 and 2 hold three of the eight matches"
    );

    let counts = |stdout: &[u8]| {
        String::from_utf8_lossy(stdout)
            .lines()
            .filter(|line| !line.contains("\"type\":\"run\"") && !line.contains("elapsed"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let grouped = ask(serde_json::json!({"group_by": {"kind": "document"}}), &[]);
    assert_eq!(
        counts(&grouped),
        counts(&direct("summarize", &["--by-document"]))
    );
    assert!(!counts(&grouped).is_empty());
}

/// A question that names no corpus is asked of the one `--corpus` gives, and
/// `--corpus` moves a question saved against one corpus to another.
#[test]
fn a_question_without_a_corpus_is_asked_of_the_one_given() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let ling = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store).arg("--json");
        command
    };
    let mut analyses = Vec::new();
    for (name, text) in [("cats", "猫。\n猫と犬。\n"), ("dogs", "犬。\n")] {
        let root = directory.path().join(format!("{name}.md"));
        fs::write(&root, text).unwrap();
        let build = ling()
            .args(["corpus", "build", "--name", name, "--dict-path"])
            .arg(dictionary.path())
            .arg(&root)
            .output()
            .unwrap();
        assert_success(&build);
        let built = String::from_utf8(build.stdout).unwrap();
        analyses.push(
            built
                .split(".a1.")
                .nth(1)
                .and_then(|rest| rest.split('.').next())
                .unwrap()
                .to_owned(),
        );
    }

    let file = directory.path().join("question.json");
    let run = |document: serde_json::Value, corpus: Option<&str>| {
        fs::write(&file, document.to_string()).unwrap();
        let mut command = ling();
        command.args(["question", "run"]).arg(&file);
        if let Some(corpus) = corpus {
            command.args(["--corpus", corpus]);
        }
        command.args(["--", "--limit", "all"]).output().unwrap()
    };
    let portable = serde_json::json!({
        "format": "lingrep.question/v2",
        "catalog": {"source": SOURCE},
    });
    let direct = |corpus: &str| {
        let output = ling()
            .args(["matches", "--limit", "all", "--pattern", SOURCE])
            .args(["--corpus", corpus])
            .output()
            .unwrap();
        assert_success(&output);
        match_records(&output.stdout)
    };

    for corpus in ["cats", "dogs"] {
        let answered = run(portable.clone(), Some(corpus));
        assert_success(&answered);
        assert_eq!(match_records(&answered.stdout), direct(corpus));
    }
    let unnamed = run(portable.clone(), None);
    assert!(!unnamed.status.success());
    assert!(String::from_utf8_lossy(&unnamed.stderr).contains("--corpus"));

    let mut pinned = portable.clone();
    pinned["corpus"] = serde_json::json!({"name": "cats", "analysis": analyses[0]});
    let moved = run(pinned.clone(), Some("dogs"));
    assert_success(&moved);
    assert_eq!(match_records(&moved.stdout), direct("dogs"));

    pinned["exclude_sentences"] = serde_json::json!([0]);
    let tied = run(pinned, Some("dogs"));
    assert!(!tied.status.success());
    assert!(String::from_utf8_lossy(&tied.stderr).contains(&analyses[0]));
}

/// A question's catalog is a whole `.lx` source and may publish several
/// patterns; the answer holds the matches of each.
#[test]
fn a_question_with_several_patterns_answers_for_each() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫と犬。\n").unwrap();
    let artifact = directory.path().join("corpus.lingcorpus");
    assert_success(
        &lingrep()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .arg("--output")
            .arg(&artifact)
            .arg(&root)
            .output()
            .unwrap(),
    );
    let file = directory.path().join("question.json");
    fs::write(
        &file,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": "pattern cat := [text=猫].\npattern dog := [text=犬].\n"},
        })
        .to_string(),
    )
    .unwrap();
    let output = lingrep()
        .args(["--json", "question", "run"])
        .arg(&file)
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&output);
    let mut patterns = crate::support::parse_jsonl(&output.stdout)
        .into_iter()
        .filter(|event| event["type"] == "match")
        .map(|event| event["data"]["pattern"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    patterns.sort();
    assert_eq!(patterns, ["cat", "dog"]);
}

/// A contrast question gives the rows `ling contrast` gives over a count table
/// of the same corpus and catalog.
#[test]
fn a_contrast_question_answers_like_contrast_over_a_count_table() {
    let fixture = crate::contrast::fixture();
    let source = fs::read_to_string(&fixture.catalog).unwrap();
    let scope = "@document.genre = \"novel\"";
    let versus = "@document.genre = \"essay\"";
    let rows = |events: Vec<serde_json::Value>| {
        events
            .into_iter()
            .filter(|event| event["type"] != "run")
            .map(|event| {
                let mut data = event["data"].clone();
                for timing in ["elapsed_millis", "query_millis"] {
                    data.as_object_mut().unwrap().remove(timing);
                }
                data
            })
            .collect::<Vec<_>>()
    };
    let direct = rows(crate::contrast::contrast(
        &fixture,
        &["--where", scope, "--versus", versus, "--top", "all"],
    ));
    assert!(!direct.is_empty());

    let file = fixture.directory.path().join("question.json");
    let ask = |extra: serde_json::Value| {
        let mut document = serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": source},
            "where": scope,
            "contrast": {"versus": versus},
        });
        for (key, value) in extra.as_object().unwrap() {
            document[key.as_str()] = value.clone();
        }
        fs::write(&file, document.to_string()).unwrap();
        crate::support::lingrep_without_dictionary()
            .args(["--json", "question", "run"])
            .arg(&file)
            .arg("--corpus")
            .arg(&fixture.artifact)
            .args(["--", "--top", "all"])
            .output()
            .unwrap()
    };
    let answered = ask(serde_json::json!({}));
    assert_success(&answered);
    assert_eq!(rows(crate::support::parse_jsonl(&answered.stdout)), direct);

    let grouped = ask(serde_json::json!({"group_by": {"kind": "document"}}));
    assert!(!grouped.status.success());
    assert!(String::from_utf8_lossy(&grouped.stderr).contains("group_by"));
}
