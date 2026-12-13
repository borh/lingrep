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
fn saved_match_sets_preserve_grouping_and_require_the_prepared_artifact() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.conllu");
    let artifact = scratch.path().join("a.lingcorpus");
    let other = scratch.path().join("b.lingcorpus");
    let question = scratch.path().join("query.json");
    let destination = scratch.path().join("saved.lingmatches");
    let refused = scratch.path().join("refused.lingmatches");
    let build = |path: &std::path::Path| {
        assert_success(
            &lingrep()
                .args(["corpus", "build", "--output"])
                .arg(path)
                .arg(&source)
                .output()
                .unwrap(),
        );
    };
    fs::write(
        &source,
        "1\twalked\twalk\tVERB\t_\t_\t0\troot\t_\t_\n2\tcat\tcat\tNOUN\t_\t_\t1\tobj\t_\t_\n",
    )
    .unwrap();
    build(&artifact);
    fs::write(&source, "1\tother\tother\tNOUN\t_\t_\t0\troot\t_\t_\n").unwrap();
    build(&other);
    let catalog = "key: [$v.lemma]\np := (?<v> [upos=VERB]).\nlexicon animals by [text] := {\"cat\"}.\nsurface := [text=cat].";
    fs::write(
        &question,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": catalog},
        })
        .to_string(),
    )
    .unwrap();
    let ask = || {
        let mut command = lingrep();
        command
            .args(["--json", "question", "run"])
            .arg(&question)
            .arg("--corpus")
            .arg(&artifact);
        command
    };
    let save = |path: &std::path::Path| {
        let mut command = ask();
        command.arg("--save-match-set").arg(path);
        command
    };
    let direct_matches = ask().output().unwrap();
    assert_success(&direct_matches);
    let direct = ask().arg("--summarize").output().unwrap();
    assert_success(&direct);
    assert_success(&save(&destination).output().unwrap());
    let stored = fs::read(destination.join("matches.jsonl")).unwrap();
    assert_eq!(
        match_records(&stored),
        match_records(&direct_matches.stdout)
    );
    let summarize = |path: &std::path::Path| {
        lingrep()
            .args(["--json", "summarize", "--match-set"])
            .arg(&destination)
            .arg("--corpus")
            .arg(path)
            .output()
            .unwrap()
    };
    let replay = summarize(&artifact);
    assert_success(&replay);
    let rows = |stdout: &[u8]| {
        crate::support::parse_jsonl(stdout)
            .into_iter()
            .filter(|event| event["type"] == "summary")
            .collect::<Vec<_>>()
    };
    let expected = rows(&direct.stdout);
    assert_eq!(expected.len(), 3);
    assert_eq!(rows(&replay.stdout), expected);

    let wrong = summarize(&other);
    assert!(!wrong.status.success());
    assert!(wrong.stdout.is_empty());
    assert!(!save(&destination).output().unwrap().status.success());
    assert_eq!(fs::read(destination.join("matches.jsonl")).unwrap(), stored);
    for flag in ["--limit=1", "--retain=1"] {
        let partial = save(&refused).args(["--", flag]).output().unwrap();
        assert!(!partial.status.success());
        assert!(!refused.exists());
    }
    fs::write(
        destination.join("groups.jsonl"),
        b"corrupt
",
    )
    .unwrap();
    let corrupt = summarize(&artifact);
    assert!(!corrupt.status.success());
    assert!(corrupt.stdout.is_empty());
}

#[test]
fn saved_match_set_question_replays_the_overridden_corpus() {
    let scratch = tempfile::tempdir().unwrap();
    let store = scratch.path().join("names");
    let command = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store);
        command
    };
    for name in ["original", "selected"] {
        let source = scratch.path().join(format!("{name}.conllu"));
        let artifact = scratch.path().join(format!("{name}.lingcorpus"));
        fs::write(
            &source,
            format!("1\t{name}\t{name}\tNOUN\t_\t_\t0\troot\t_\t_\n"),
        )
        .unwrap();
        assert_success(
            &command()
                .args(["corpus", "build", "--output"])
                .arg(&artifact)
                .arg(&source)
                .output()
                .unwrap(),
        );
        assert_success(
            &command()
                .args(["corpus", "name", name])
                .arg(&artifact)
                .output()
                .unwrap(),
        );
    }
    let question = scratch.path().join("question.json");
    fs::write(
        &question,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": "p := [upos=NOUN]."},
            "corpus": {"name": "original"},
        })
        .to_string(),
    )
    .unwrap();
    let destination = scratch.path().join("saved.lingmatches");
    assert_success(
        &command()
            .args(["--json", "question", "run"])
            .arg(&question)
            .args(["--corpus", "selected", "--save-match-set"])
            .arg(&destination)
            .output()
            .unwrap(),
    );

    let recipe = destination.join("question.json");
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&recipe).unwrap()).unwrap();
    assert_eq!(saved["corpus"]["name"], "selected");
    let replay = command()
        .args(["--json", "question", "run"])
        .arg(&recipe)
        .output()
        .unwrap();
    assert_success(&replay);
    assert_eq!(
        match_records(&replay.stdout),
        match_records(&fs::read(destination.join("matches.jsonl")).unwrap())
    );
}

#[test]
fn question_selection_applies_after_publication_policy() {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("source.conllu");
    let artifact = scratch.path().join("source.lingcorpus");
    let saved = scratch.path().join("question.json");
    fs::write(
        &input,
        "1\tx\tx\tNOUN\t_\t_\t0\troot\t_\t_\n2\ty\ty\tNOUN\t_\t_\t1\tdep\t_\t_\n",
    )
    .unwrap();
    assert_success(
        &lingrep()
            .args(["corpus", "build", "--output"])
            .arg(&artifact)
            .arg(&input)
            .output()
            .unwrap(),
    );
    let ask = |source: &str, pattern: &str, overlaps: Option<&str>| {
        let question = serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": source, "pattern": pattern},
            "overlaps": overlaps,
        });
        fs::write(&saved, question.to_string()).unwrap();
        lingrep()
            .args(["--json", "question", "run"])
            .arg(&saved)
            .arg("--corpus")
            .arg(&artifact)
            .output()
            .unwrap()
    };
    let lexical = ask("p := x.\nlexicon words by [text] := {\"x\"}.", "p", None);
    assert_success(&lexical);
    let records = match_records(&lexical.stdout);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&records[0]).unwrap()["data"]["pattern"],
        "p"
    );

    let policy = "short := x.\nlong := x y.\npolicy\n  resolve patterns rank: [longest, start, end, pattern].\nend";
    let suppressed = ask(policy, "short", None);
    assert_success(&suppressed);
    assert!(match_records(&suppressed.stdout).is_empty());
    let missing = ask(policy, "missing", None);
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());

    let overridden = ask("short := x.\nlong := x y.", "short", Some("longest"));
    assert_success(&overridden);
    assert!(match_records(&overridden.stdout).is_empty());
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

    let record = store.join("animals.jsonl");
    let recorded = fs::read_to_string(&record).unwrap();
    fs::write(&root, "猫。\n犬。\n猫と犬。\n").unwrap();
    let unchanged = ask(question.clone());
    assert_success(&unchanged);
    assert_eq!(match_records(&unchanged.stdout), expected);
    assert_eq!(fs::read_to_string(&record).unwrap(), recorded);

    let mut excluding = question.clone();
    excluding["exclude_sentences"] = serde_json::json!([0]);
    fs::write(&file, excluding.to_string()).unwrap();
    let moved = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["--json", "question", "run"])
        .arg(&file)
        .args(["--corpus", "animals", "--any-analysis"])
        .output()
        .unwrap();
    assert!(!moved.status.success());
    let stderr = String::from_utf8_lossy(&moved.stderr);
    assert!(
        stderr.contains(&format!("--corpus animals@{}", analysis.get(..12).unwrap())),
        "{stderr}"
    );

    let first: serde_json::Value = serde_json::from_str(recorded.lines().next().unwrap()).unwrap();
    fs::remove_dir_all(first["artifact"].as_str().unwrap()).unwrap();
    let changed = ask(question);
    assert!(!changed.status.success());
    assert!(match_records(&changed.stdout).is_empty());
    let stderr = String::from_utf8_lossy(&changed.stderr);
    assert!(stderr.contains(analysis), "{stderr}");
}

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

    let all = match_records(&direct("matches", &["--limit", "all"]));
    assert_eq!(all.len(), 8);

    let sampled = match_records(&ask(
        serde_json::json!({"sample": {"rate_per_million": 500_000, "seed": 7}}),
        &["--limit", "all"],
    ));
    assert_eq!(
        sampled,
        match_records(&direct(
            "matches",
            &["--sample", "0.5", "--sample-seed", "7"]
        ))
    );
    assert!(
        !sampled.is_empty() && sampled.len() < all.len(),
        "a half sample with seed 7 keeps some of the eight matches and drops others: {sampled:?}"
    );

    let exclusions = directory.path().join("exclusions.json");
    fs::write(
        &exclusions,
        serde_json::json!({"analysis_identity": analysis, "sentence_ordinals": [0, 2]}).to_string(),
    )
    .unwrap();
    let excluded = match_records(&ask(
        serde_json::json!({"exclude_sentences": [0, 2]}),
        &["--limit", "all"],
    ));
    assert_eq!(
        excluded,
        match_records(&direct(
            "matches",
            &[
                "--limit",
                "all",
                "--exclude-sentences",
                exclusions.to_str().unwrap()
            ]
        ))
    );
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
    let run = |document: serde_json::Value, options: &[&str]| {
        fs::write(&file, document.to_string()).unwrap();
        let mut command = ling();
        command.args(["question", "run"]).arg(&file).args(options);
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
        let answered = run(portable.clone(), &["--corpus", corpus]);
        assert_success(&answered);
        assert_eq!(match_records(&answered.stdout), direct(corpus));
    }
    let unnamed = run(portable.clone(), &[]);
    assert!(!unnamed.status.success());
    assert!(String::from_utf8_lossy(&unnamed.stderr).contains("--corpus"));

    let mut pinned = portable.clone();
    pinned["corpus"] = serde_json::json!({"name": "cats", "analysis": analyses[0]});
    let same = run(pinned.clone(), &["--corpus", "cats"]);
    assert_success(&same);
    assert_eq!(match_records(&same.stdout), direct("cats"));
    let different = run(pinned.clone(), &["--corpus", "dogs"]);
    assert!(!different.status.success());
    assert!(different.stdout.is_empty());
    let mismatch = String::from_utf8_lossy(&different.stderr);
    assert!(mismatch.contains(&analyses[0]), "{mismatch}");
    assert!(mismatch.contains("--any-analysis"), "{mismatch}");

    let moved = run(pinned.clone(), &["--corpus", "dogs", "--any-analysis"]);
    assert_success(&moved);
    assert_eq!(match_records(&moved.stdout), direct("dogs"));

    pinned["exclude_sentences"] = serde_json::json!([0]);
    let tied = run(pinned, &["--corpus", "dogs", "--any-analysis"]);
    assert!(!tied.status.success());
    let tied_error = String::from_utf8_lossy(&tied.stderr);
    assert!(tied_error.contains(&analyses[0]));
    assert!(!tied_error.contains("--any-analysis"), "{tied_error}");

    let root = directory.path().join("cats.md");
    fs::write(&root, "猫。\n猫と犬。\n猫。\n").unwrap();
    let rebuild = ling()
        .args(["corpus", "build", "--name", "cats", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&rebuild);
    let mut rebuilt = portable;
    rebuilt["corpus"] = serde_json::json!({"name": "cats", "analysis": analyses[0]});
    rebuilt["exclude_sentences"] = serde_json::json!([0]);
    let recorded = run(rebuilt.clone(), &[]);
    assert_success(&recorded);
    let current = run(rebuilt, &["--any-analysis"]);
    assert!(!current.status.success());
    let current_error = String::from_utf8_lossy(&current.stderr);
    assert!(
        current_error.contains(&format!("--corpus cats@{}", analyses[0].get(..12).unwrap())),
        "{current_error}"
    );
}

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
    let source = "pattern cat := [text=猫].\npattern dog := [text=犬].\n";
    let catalog = directory.path().join("animals.lx");
    fs::write(&catalog, source).unwrap();
    let file = directory.path().join("question.json");
    fs::write(
        &file,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": source},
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
    let direct = lingrep()
        .args(["--json", "matches", "--patterns"])
        .arg(&catalog)
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&direct);
    let answered = match_records(&output.stdout);
    assert_eq!(answered, match_records(&direct.stdout));
    let mut patterns = crate::support::parse_jsonl(answered.join("\n").as_bytes())
        .into_iter()
        .map(|event| event["data"]["pattern"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    patterns.sort();
    assert_eq!(patterns, ["cat", "dog"]);
}

#[test]
fn write_table_rejects_questions_with_a_document_or_pattern_selection() {
    let fixture = crate::contrast::fixture();
    let key = lingrep_corpus::CountTable::read_key(&fixture.table).unwrap();
    let file = fixture.directory.path().join("question.json");
    let table = fixture.directory.path().join("partial.lingtable");
    for (pattern, document) in [(Some("cat"), None), (None, Some(0))] {
        let mut question = serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": fs::read_to_string(&fixture.catalog).unwrap()},
            "corpus": {"name": "works", "analysis": key.analysis_identity.to_string()},
        });
        if let Some(pattern) = pattern {
            question["catalog"]["pattern"] = pattern.into();
        }
        if let Some(document) = document {
            question["corpus"]["document"] = document.into();
        }
        fs::write(&file, question.to_string()).unwrap();
        let output = lingrep()
            .args(["question", "run"])
            .arg(&file)
            .arg("--corpus")
            .arg(&fixture.artifact)
            .args(["--summarize", "--", "--write-table"])
            .arg(&table)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("whole corpus and catalog"), "{error}");
        assert!(!table.exists());
    }
}

#[test]
fn a_contrast_question_answers_like_contrast_over_a_count_table() {
    let fixture = crate::contrast::fixture();
    let source = fs::read_to_string(&fixture.catalog).unwrap();
    let scope = "@document.genre = \"novel\"";
    let versus = "@document.genre = \"essay\"";
    let records = |events: Vec<serde_json::Value>| {
        events
            .into_iter()
            .map(|mut event| {
                for timing in ["elapsed_millis", "query_millis"] {
                    event["data"].as_object_mut().unwrap().remove(timing);
                }
                event
            })
            .collect::<Vec<_>>()
    };
    let mut direct = records(crate::contrast::contrast(
        &fixture,
        &["--where", scope, "--versus", versus, "--top", "all"],
    ));
    assert!(direct.len() > 3);

    let file = fixture.directory.path().join("question.json");
    let ask = |extra: serde_json::Value, options: &[&str]| {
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
            .arg("--")
            .args(options)
            .output()
            .unwrap()
    };
    let answered = ask(serde_json::json!({}), &["--top", "all"]);
    assert_success(&answered);
    let answered = records(crate::support::parse_jsonl(&answered.stdout));
    assert_eq!(answered[0]["type"], "run");
    assert_eq!(answered[0]["data"]["table"], "");
    direct[0]["data"]["table"] = "".into();
    assert_eq!(answered, direct);

    for (extra, options, message) in [
        (
            serde_json::json!({"group_by": {"kind": "document"}}),
            &[][..],
            "group_by",
        ),
        (
            serde_json::json!({"overlaps": "keep"}),
            &[][..],
            "cannot set `overlaps`",
        ),
        (serde_json::json!({}), &["--tsv"][..], "no TSV output"),
        (
            serde_json::json!({}),
            &["--table", "other.lingtable"][..],
            "`--table` after `--` would change the answer",
        ),
        (
            serde_json::json!({}),
            &["--recompute", "{}"][..],
            "`--recompute` after `--` would change the answer",
        ),
    ] {
        let rejected = ask(extra, options);
        assert_eq!(rejected.status.code(), Some(2));
        assert!(rejected.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains(message), "{stderr}");
    }

    let missing_source = crate::support::lingrep_without_dictionary()
        .args(["--json", "contrast", "--patterns"])
        .arg(&fixture.catalog)
        .arg("--corpus")
        .arg(&fixture.artifact)
        .output()
        .unwrap();
    assert_eq!(missing_source.status.code(), Some(2));
    assert!(missing_source.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&missing_source.stderr);
    assert!(
        stderr.contains("required arguments were not provided"),
        "{stderr}"
    );
    assert!(
        stderr.contains("--table") && stderr.contains("--recompute"),
        "{stderr}"
    );
}

#[test]
fn a_contrast_question_reports_its_catalog_like_a_matches_question() {
    let fixture = crate::contrast::fixture();
    let file = fixture.directory.path().join("question.json");
    let ask = |source: &str, contrast: bool, json: bool| {
        let mut document = serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": source},
        });
        if contrast {
            document["contrast"] = serde_json::json!({});
        }
        fs::write(&file, document.to_string()).unwrap();
        let mut command = crate::support::lingrep_without_dictionary();
        if json {
            command.arg("--json");
        }
        command
            .args(["question", "run"])
            .arg(&file)
            .arg("--corpus")
            .arg(&fixture.artifact)
            .output()
            .unwrap()
    };
    for (source, located) in [
        ("pattern cat := [text=猫.\n", true),
        (
            "pattern object := (?<h> [upos=VERB]) []* (?<d> [upos=NOUN]) where $h -[obj]-> $d.\n",
            false,
        ),
        (
            "pattern cat := [text=猫].\npattern subj := [dep.rel=nsubj].\n",
            true,
        ),
    ] {
        for json in [true, false] {
            let listed = ask(source, false, json);
            let contrasted = ask(source, true, json);
            assert_eq!(listed.status.code(), contrasted.status.code(), "{source}");
            let stderr = String::from_utf8_lossy(&contrasted.stderr);
            assert_eq!(String::from_utf8_lossy(&listed.stderr), stderr, "{source}");
            assert!(!stderr.is_empty(), "{source}");
            assert_eq!(stderr.contains("inline.lx"), located, "{source}: {stderr}");
        }
    }
}

#[test]
fn options_that_change_the_answer_are_rejected_after_the_separator() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n").unwrap();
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
    let ask = |contrast: bool, options: &[&str]| {
        let mut document = serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": SOURCE},
        });
        if contrast {
            document["contrast"] = serde_json::json!({});
        }
        fs::write(&file, document.to_string()).unwrap();
        lingrep()
            .args(["question", "run"])
            .arg(&file)
            .arg("--corpus")
            .arg(&artifact)
            .arg("--")
            .args(options)
            .output()
            .unwrap()
    };
    for (contrast, options, field) in [
        (false, &["--where", "@document.year > 1"][..], "`where`"),
        (false, &["--sample=0.5"][..], "`sample`"),
        (false, &["--sample-seed", "3"][..], "`sample`"),
        (
            false,
            &["--exclude-sentences", "x.json"][..],
            "`exclude_sentences`",
        ),
        (false, &["--overlaps", "keep"][..], "`overlaps`"),
        (false, &["--by-document"][..], "`group_by`"),
        (
            false,
            &["--limit", "all", "--by-window=2"][..],
            "`group_by`",
        ),
        (false, &["-f", "x.lx"][..], "`catalog.source`"),
        (
            true,
            &["--versus", "@document.year > 1"][..],
            "`contrast.versus`",
        ),
        (true, &["--where", "@document.year > 1"][..], "`where`"),
    ] {
        let rejected = ask(contrast, options);
        assert_eq!(rejected.status.code(), Some(2), "{options:?}");
        assert!(rejected.stdout.is_empty(), "{options:?}");
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(stderr.contains(field), "{options:?}: {stderr}");
    }

    let unknown = ask(false, &["--bogus"]);
    assert_eq!(unknown.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(stderr.contains("'--bogus'"), "{stderr}");
    assert!(stderr.contains("ling question run"), "{stderr}");
    assert!(!stderr.contains("\\u{"), "{stderr}");
    assert!(!stderr.contains("--pattern <PATTERN>"), "{stderr}");
}

#[test]
fn a_question_is_colored_like_its_command() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n").unwrap();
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
        serde_json::json!({"format": "lingrep.question/v2", "catalog": {"source": SOURCE}})
            .to_string(),
    )
    .unwrap();
    let answered = lingrep()
        .env_remove("NO_COLOR")
        .args(["--color", "always", "question", "run"])
        .arg(&file)
        .arg("--corpus")
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&answered);
    let direct = lingrep()
        .env_remove("NO_COLOR")
        .args([
            "--color",
            "always",
            "matches",
            "--pattern",
            SOURCE,
            "--corpus",
        ])
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&direct);
    assert!(
        direct.stdout.contains(&0x1b),
        "matches --color always colors its lines"
    );
    assert_eq!(answered.stdout, direct.stdout);
}

#[test]
fn an_excluded_sentence_outside_the_corpus_is_reported_as_the_question_field() {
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
        .unwrap();
    let file = directory.path().join("question.json");
    fs::write(
        &file,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": SOURCE},
            "corpus": {"name": "animals", "analysis": analysis},
            "exclude_sentences": [0, 999],
        })
        .to_string(),
    )
    .unwrap();
    let rejected = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["question", "run"])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(rejected.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(stderr.contains("`exclude_sentences`"), "{stderr}");
    assert!(stderr.contains("999"), "{stderr}");
    assert!(!stderr.contains("--exclude-sentences"), "{stderr}");
}

#[test]
fn browser_question_document_selection_requires_a_pinned_analysis_and_no_scope() {
    let scratch = tempfile::tempdir().unwrap();
    let file = scratch.path().join("question.json");
    for (fixture, analysis_field) in [
        (
            include_str!("../../../lingrep-web/question-ui/question-v1.json"),
            "/analysis",
        ),
        (
            include_str!("../../../lingrep-web/question-ui/question-v2.json"),
            "/corpus/analysis",
        ),
    ] {
        let question: serde_json::Value = serde_json::from_str(fixture).unwrap();
        let mut with_scope = question.clone();
        with_scope["where"] = serde_json::json!("@document.year >= 1900");
        let mut without_analysis = question;
        *without_analysis.pointer_mut(analysis_field).unwrap() = if analysis_field == "/analysis" {
            serde_json::json!("")
        } else {
            serde_json::Value::Null
        };
        for (invalid, field) in [
            (with_scope, "`where`"),
            (without_analysis, "`corpus.analysis`"),
        ] {
            fs::write(&file, invalid.to_string()).unwrap();
            let output = lingrep()
                .args(["question", "run"])
                .arg(&file)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(2));
            assert!(output.stdout.is_empty());
            let diagnostic = String::from_utf8_lossy(&output.stderr);
            assert!(
                diagnostic.contains("`corpus.document`") && diagnostic.contains(field),
                "{diagnostic}"
            );
        }
    }
}

#[cfg(feature = "web")]
#[test]
fn question_link_rejects_unknown_published_names_in_policy_catalogs() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("question.json");
    for (expression, vectors) in [
        ("x", None),
        ("[lemma near 猫 >= 0.9]", Some("b".repeat(64))),
    ] {
        let source = format!(
            "short := {expression}.\nlong := x y.\npolicy\n  resolve patterns rank: [longest, start, end, pattern].\nend"
        );
        let question = |pattern| {
            serde_json::json!({
                "format": "lingrep.question/v2",
                "catalog": {"source": source, "pattern": pattern},
                "corpus": {"name": "works", "analysis": "a".repeat(64)},
                "vectors_blake3": vectors,
            })
        };
        let link = |pattern| {
            fs::write(&file, question(pattern).to_string()).unwrap();
            lingrep()
                .env_remove("LINGREP_VECTORS_PATH")
                .env("LINGREP_CORPUS_HOME", directory.path().join("registry"))
                .args(["question", "run"])
                .arg(&file)
                .args(["--", "--link=research=https://example.test/"])
                .output()
                .unwrap()
        };
        let missing = link("missing");
        assert_eq!(missing.status.code(), Some(2), "{missing:?}");
        assert!(missing.stdout.is_empty());
        let error = String::from_utf8_lossy(&missing.stderr);
        assert!(error.contains("no pattern named missing"), "{error}");
        assert_success(&link("short"));
    }
}

#[cfg(feature = "web")]
#[test]
fn a_saved_search_link_uses_recorded_inputs_without_local_copies() {
    let scratch = tempfile::tempdir().unwrap();
    let saved = scratch.path().join("question.json");
    let store = scratch.path().join("registry");
    let analysis = "a".repeat(64);
    let digest = "b".repeat(64);
    fs::write(
        &saved,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": "word := [lemma near 猫 >= 0.9].", "pattern": "word"},
            "corpus": {"name": "original", "analysis": analysis.to_uppercase(), "document": 0},
            "vectors_blake3": digest
        })
        .to_string(),
    )
    .unwrap();

    let command = || {
        let mut command = lingrep();
        command
            .env("LINGREP_CORPUS_HOME", &store)
            .env_remove("LINGREP_VECTORS_PATH")
            .args(["question", "run"])
            .arg(&saved);
        command
    };
    let destination = "--link=research=https://example.test/study/";
    let link = command().args(["--", destination]).output().unwrap();
    assert_success(&link);
    let url = String::from_utf8(link.stdout).unwrap();
    assert!(
        url.starts_with("https://example.test/study/#open-question="),
        "{url}"
    );
    for part in [
        &analysis,
        &digest,
        "%22name%22%3A%22research%22",
        "%22document%22%3A0",
    ] {
        assert!(url.contains(part), "{part} missing in {url}");
    }
    assert!(!store.exists());

    for options in [
        vec!["--", "--serve"],
        vec!["--corpus", "./missing.lingcorpus", "--", destination],
        vec![],
    ] {
        let answer = command().args(options).output().unwrap();
        assert!(!answer.status.success());
        assert!(answer.stdout.is_empty());
    }

    fs::write(
        &saved,
        serde_json::json!({
            "format": "lingrep.question/v2",
            "catalog": {"source": "word := [lemma near 猫 >= 0.9"},
            "corpus": {"name": "original", "analysis": analysis},
            "vectors_blake3": digest
        })
        .to_string(),
    )
    .unwrap();
    let malformed = command().args(["--", destination]).output().unwrap();
    assert_eq!(malformed.status.code(), Some(2));
    assert!(malformed.stdout.is_empty());
}

#[test]
fn web_question_replays_pattern_document_and_vector_selections() {
    let scratch = tempfile::tempdir().unwrap();
    let corpus = scratch.path().join("source.conllu");
    let artifact = scratch.path().join("source.lingcorpus");
    let vectors = scratch.path().join("vectors.vec");
    let saved = scratch.path().join("question.json");
    fs::write(&corpus,
        "# newdoc id = first\n1\twalk\twalk\tVERB\t_\t_\t0\troot\t_\t_\n\n# newdoc id = second\n1\tstroll\tstroll\tVERB\t_\t_\t0\troot\t_\t_\n"
    ).unwrap();
    fs::write(&vectors, "2 2\nwalk 1 0\nstroll 1 0\n").unwrap();
    let build = lingrep()
        .args(["corpus", "build", "--output"])
        .arg(&artifact)
        .arg(&corpus)
        .output()
        .unwrap();
    assert_success(&build);
    let analysis = lingrep_corpus::CorpusArtifact::open(&artifact)
        .unwrap()
        .analysis_identity()
        .as_bytes()
        .to_owned();
    let analysis = lingrep_corpus::format_identity(&analysis);
    let digest = lingrep_corpus::word_vectors::VectorTable::open(&vectors)
        .unwrap()
        .digest()
        .to_hex()
        .to_string();
    let source = "fragment verb := (?<verb> [lemma near walk >= 0.9]).\nkey: [$hit::verb.lemma]\np := @verb::hit.\nother := [].";
    let question = serde_json::json!({
        "format": "lingrep.question/v2",
        "catalog": {"source": source, "pattern": "p"},
        "corpus": {"name": "source", "analysis": analysis, "document": 1},
        "vectors_blake3": digest
    });
    fs::write(&saved, question.to_string()).unwrap();
    let run = |table: Option<&std::path::Path>| {
        let mut command = lingrep();
        command.env_remove("LINGREP_VECTORS_PATH");
        if let Some(path) = table {
            command.env("LINGREP_VECTORS_PATH", path);
        }
        command
            .args(["--json", "question", "run"])
            .arg(&saved)
            .arg("--corpus")
            .arg(&artifact)
            .output()
            .unwrap()
    };
    let result = run(Some(&vectors));
    assert_success(&result);
    let records = match_records(&result.stdout);
    let [only] = records.as_slice() else {
        panic!("{records:?}")
    };
    let event: serde_json::Value = serde_json::from_str(only).unwrap();
    assert_eq!(event["data"]["pattern"], "p");
    assert_eq!(event["data"]["document_ordinal"], 1);
    assert_eq!(event["data"]["surface"], "stroll");
    assert_eq!(
        event["data"]["captures"][0]["hygienic_path"],
        "p/verb#1/verb"
    );
    assert_eq!(event["data"]["key"][0]["value"], "stroll");

    let patterns = scratch.path().join("patterns.lx");
    fs::write(&patterns, source).unwrap();
    let direct = lingrep()
        .args(["--json", "matches", "--patterns"])
        .arg(&patterns)
        .arg("--corpus")
        .arg(&artifact)
        .arg("--vectors")
        .arg(&vectors)
        .output()
        .unwrap();
    assert_success(&direct);
    let mut direct_record = match_records(&direct.stdout)
        .iter()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|event| event["data"]["pattern"] == "p" && event["data"]["document_ordinal"] == 1)
        .unwrap();
    direct_record["data"]["sequence"] = serde_json::json!(0);
    assert_eq!(event, direct_record);

    #[cfg(feature = "web")]
    {
        let link = |options: &[&str]| {
            lingrep()
                .env_remove("LINGREP_VECTORS_PATH")
                .args(["question", "run"])
                .arg(&saved)
                .arg("--corpus")
                .arg(&artifact)
                .args(["--", "--link", "research=https://example.test/study/"])
                .args(options)
                .output()
                .unwrap()
        };
        let mut with_view = question.clone();
        with_view["presentation"] = serde_json::json!({"view": {"section": "document"}});
        with_view["overlaps"] = serde_json::json!("catalog");
        fs::write(&saved, with_view.to_string()).unwrap();
        let output = link(&["--limit", "all"]);
        assert_success(&output);
        let url = String::from_utf8(output.stdout).unwrap();
        assert!(
            url.starts_with("https://example.test/study/#open-question="),
            "{url}"
        );
        for part in [
            "lingrep.question%2Fv2",
            "%22pattern%22%3A%22p%22",
            "%22name%22%3A%22research%22",
            "%22document%22%3A1",
            &analysis,
            &digest,
        ] {
            assert!(url.contains(part), "missing {part} in {url}");
        }
        assert!(!url.contains("presentation"), "{url}");
        assert!(!url.contains("%22overlaps%22"), "{url}");
        let bounded = link(&["--limit", "1"]);
        assert!(!bounded.status.success());
        assert!(bounded.stdout.is_empty());
        assert!(String::from_utf8_lossy(&bounded.stderr).contains("--limit all"));
        with_view["sample"] = serde_json::json!({"rate_per_million": 500_000});
        fs::write(&saved, with_view.to_string()).unwrap();
        let sampled = link(&[]);
        assert!(!sampled.status.success());
        assert!(sampled.stdout.is_empty());
        assert!(String::from_utf8_lossy(&sampled.stderr).contains("sampling"));
        fs::write(&saved, question.to_string()).unwrap();
    }

    let changed = scratch.path().join("different.vec");
    fs::write(&changed, "2 2\nwalk 1 0\nstroll 0 1\n").unwrap();
    for table in [None, Some(changed.as_path())] {
        let rejected = run(table);
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());
        assert!(String::from_utf8_lossy(&rejected.stderr).contains("vectors_blake3"));
    }

    let legacy = serde_json::json!({
        "format": "lingrep.question/v1",
        "source": source,
        "pattern": "p",
        "corpus": "source",
        "analysis": analysis,
        "where": "",
        "document": 1,
        "vectors_blake3": digest,
    });
    fs::write(&saved, legacy.to_string()).unwrap();
    let replay = run(Some(&vectors));
    assert_success(&replay);
    assert_eq!(match_records(&replay.stdout), records);
}
