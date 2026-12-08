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
        "catalogue": {"source": SOURCE},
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

    fs::write(&root, "猫。\n犬。\n猫と犬。\n").unwrap();
    let changed = ask(question);
    assert!(!changed.status.success());
    assert!(match_records(&changed.stdout).is_empty());
    let stderr = String::from_utf8_lossy(&changed.stderr);
    assert!(stderr.contains(analysis), "{stderr}");
}
