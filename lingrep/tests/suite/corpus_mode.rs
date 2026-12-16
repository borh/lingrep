//! Which corpus a query reads, when the caller did not name one.

// Exempt test code from the workspace panic deny-floor (see docs/lint-policy.md).
#![allow(clippy::panic, clippy::unwrap_used)]

use crate::support::{assert_success, lingrep};
use lingrep_core::testing::MiniDictionary;
use std::fs;

/// Explicitly cached and default-direct execution answer the same question.
///
/// Records are compared, not counts — the two paths reach
/// publication through different sources, and a difference between them would
/// be a difference in evidence, not in arithmetic.
#[test]
fn explicit_cache_and_default_direct_publish_the_same_records() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n猫と犬。\n").unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern animal := [text in {猫, 犬}].\n").unwrap();

    let run = |mode: &[&str]| {
        let output = lingrep()
            .args(["matches", "--json", "--limit", "all", "--patterns"])
            .arg(&patterns)
            .args(["--dict-path"])
            .arg(dictionary.path())
            .args(mode)
            .arg(&root)
            .output()
            .unwrap();
        assert_success(&output);
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| line.contains("\"type\":\"match\""))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };

    let direct = run(&[]);
    assert!(!direct.is_empty(), "the fixture matches something");
    assert!(
        artifacts_beside(&root).is_empty(),
        "the default neither reads nor publishes an artifact"
    );

    let prepared = run(&["--cache"]);
    assert_eq!(prepared, direct, "preparing does not change the answer");
    let published = artifacts_beside(&root);
    assert_eq!(published.len(), 1, "--cache publishes exactly one artifact");

    let reused = run(&["--cache"]);
    assert_eq!(reused, direct, "reusing does not change the answer");
    assert_eq!(
        artifacts_beside(&root),
        published,
        "reuse publishes nothing further"
    );

    // And `corpus build` recognizes what the query published as its own, which
    // is what makes them one artifact rather than two spellings of one.
    let build = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    assert_eq!(
        artifacts_beside(&root),
        published,
        "corpus build reuses the artifact a default query published"
    );
}

#[test]
fn tokenize_populates_the_explicit_cache_and_attributes_reuses_it() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.txt");
    fs::write(&root, "猫。\n犬。\n").unwrap();

    let tokenized = lingrep()
        .args(["tokenize", "--json", "--cache", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&tokenized);
    let published = artifacts_beside(&root);
    assert_eq!(published.len(), 1, "tokenize populates the shared cache");

    let attributes = lingrep()
        .args([
            "coverage",
            "--json",
            "--cache",
            "--progress",
            "always",
            "--dict-path",
        ])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&attributes);
    assert_eq!(artifacts_beside(&root), published);
    assert!(
        String::from_utf8_lossy(&attributes.stderr).contains("reusing the prepared artifact"),
        "attributes should report reuse: {}",
        String::from_utf8_lossy(&attributes.stderr)
    );
}

#[test]
fn a_human_query_prints_the_prepared_artifact_path_once_and_reuse_writes_no_stderr() {
    let dictionary = MiniDictionary::new();
    let run = |root: &std::path::Path, progress: &str| {
        let output = lingrep()
            .args([
                "matches",
                "--cache",
                "--pattern",
                "[text=猫].",
                "--dict-path",
            ])
            .arg(dictionary.path())
            .args(["--progress", progress])
            .arg(root)
            .output()
            .unwrap();
        assert_success(&output);
        String::from_utf8(output.stderr).unwrap()
    };

    for progress in ["never", "always"] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("corpus.txt");
        fs::write(&root, "猫。\n").unwrap();

        let prepared = run(&root, progress);
        let published = artifacts_beside(&root);
        assert_eq!(published.len(), 1);
        let receipt = format!("prepared corpus: {}\n", published[0].display());
        assert_eq!(
            prepared.matches("prepared").count(),
            1,
            "{progress}: {prepared}"
        );
        if progress == "never" {
            assert_eq!(prepared, receipt);
        } else {
            let passes = "identity pass: read 1 sources\nbuild pass: stored 1 sentences\n";
            assert!(
                prepared.starts_with(&format!("{passes}{receipt}")),
                "{progress}: {prepared}"
            );
        }

        assert_eq!(run(&root, "auto"), "", "reuse under auto");
    }
}

#[test]
fn json_corpus_build_names_the_artifact_that_cache_queries_reuse() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("corpus.txt");
    fs::write(&root, "猫。\n").unwrap();
    let artifact_path = |args: &[&std::ffi::OsStr]| {
        let output = lingrep().arg("--json").args(args).output().unwrap();
        assert_success(&output);
        let run: serde_json::Value = serde_json::from_str(
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(run["type"], "run");
        run["data"]["artifact_path"].as_str().unwrap().to_owned()
    };
    let build = || {
        artifact_path(&[
            "corpus".as_ref(),
            "build".as_ref(),
            "--dict-path".as_ref(),
            dictionary.path().as_os_str(),
            root.as_os_str(),
        ])
    };

    let built = build();
    assert_eq!(artifacts_beside(&root), [std::path::PathBuf::from(&built)]);
    assert_eq!(build(), built, "a second build reuses the artifact");

    let query = lingrep()
        .args([
            "matches",
            "--cache",
            "--pattern",
            "[text=猫].",
            "--dict-path",
        ])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&query);
    assert_eq!(artifacts_beside(&root), [std::path::PathBuf::from(&built)]);

    assert_eq!(
        artifact_path(&["corpus".as_ref(), "inspect".as_ref(), built.as_ref()]),
        built
    );
}

#[test]
fn cache_rejects_stdin_before_reading_it() {
    let dictionary = MiniDictionary::new();
    let output = lingrep()
        .args(["tokenize", "--cache", "--dict-path"])
        .arg(dictionary.path())
        .arg("-")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("stdin cannot be reopened"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_declared_plain_text_directory_builds_one_document_per_txt_file() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("works");
    fs::create_dir_all(root.join("b")).unwrap();
    fs::write(root.join("a.txt"), "猫。\n").unwrap();
    fs::write(root.join("b/c.TXT"), "犬。\n").unwrap();
    fs::write(root.join("notes.md"), "猫と犬。\n").unwrap();
    let artifact = directory.path().join("works.lingcorpus");

    let build = lingrep()
        .args(["corpus", "build", "--input-format", "plain", "--dict-path"])
        .arg(dictionary.path())
        .arg("--output")
        .arg(&artifact)
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);

    let matches = |input: &[&std::ffi::OsStr]| {
        let output = lingrep()
            .args(["matches", "--json", "--limit", "all"])
            .args(["--pattern", "animal := [text in {猫, 犬}]."])
            .args(input)
            .output()
            .unwrap();
        assert_success(&output);
        crate::support::parse_jsonl(&output.stdout)
            .into_iter()
            .filter(|event| event["type"] == "match")
            .collect::<Vec<_>>()
    };
    let prepared = matches(&["--corpus".as_ref(), artifact.as_os_str()]);
    let sources = prepared
        .iter()
        .map(|record| record["data"]["source_name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(sources, ["a.txt", "b/c.TXT"]);

    let direct = matches(&[
        "--input-format".as_ref(),
        "plain".as_ref(),
        "--dict-path".as_ref(),
        dictionary.path().as_os_str(),
        root.as_os_str(),
    ]);
    assert_eq!(
        direct
            .iter()
            .map(|record| &record["data"]["surface"])
            .collect::<Vec<_>>(),
        prepared
            .iter()
            .map(|record| &record["data"]["surface"])
            .collect::<Vec<_>>(),
    );
}

#[test]
fn an_inferred_markdown_directory_without_md_files_names_the_plain_text_flag() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("works");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a.txt"), "猫。\n").unwrap();

    let output = lingrep()
        .args(["corpus", "build", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--input-format plain"), "{stderr}");
}

fn artifacts_beside(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = fs::read_dir(root.parent().unwrap())
        .unwrap()
        .filter_map(|entry| {
            let path = entry.unwrap().path();
            path.extension()
                .is_some_and(|suffix| suffix == "lingcorpus")
                .then_some(path)
        })
        .collect::<Vec<_>>();
    found.sort();
    found
}

#[test]
fn a_named_corpus_resolves_to_the_current_artifact_of_its_source() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n").unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern animal := [text in {猫, 犬}].\n").unwrap();

    let build = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["corpus", "build", "--name", "animals", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    let published = artifacts_beside(&root);
    assert_eq!(published.len(), 1);

    let matches = |corpus: &std::ffi::OsStr| {
        let output = lingrep()
            .env("LINGREP_CORPUS_HOME", &store)
            .args(["matches", "--json", "--limit", "all", "--patterns"])
            .arg(&patterns)
            .arg("--corpus")
            .arg(corpus)
            .output()
            .unwrap();
        assert_success(&output);
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| line.contains("\"type\":\"match\""))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };

    let by_path = matches(published[0].as_os_str());
    assert_eq!(by_path.len(), 2, "the fixture matches both sentences");
    assert_eq!(matches("animals".as_ref()), by_path);
    assert_eq!(
        artifacts_beside(&root),
        published,
        "a current artifact is reused"
    );

    let shadow = tempfile::tempdir().unwrap();
    fs::create_dir(shadow.path().join("animals")).unwrap();
    let shadowed = lingrep()
        .current_dir(shadow.path())
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["matches", "--json", "--limit", "all", "--patterns"])
        .arg(&patterns)
        .args(["--corpus", "animals"])
        .output()
        .unwrap();
    assert_success(&shadowed);

    fs::write(&root, "猫。\n犬。\n猫と犬。\n").unwrap();
    assert_eq!(
        matches("animals".as_ref()).len(),
        4,
        "the name reads the changed source"
    );
    let first = published[0].to_str().unwrap().split(".a1.").nth(1).unwrap();
    let earlier = format!("animals@{}", first.chars().take(12).collect::<String>());
    assert_eq!(
        matches(earlier.as_ref()),
        by_path,
        "the analysis the name stood for earlier stays addressable"
    );
    let record = fs::read_to_string(store.join("animals.jsonl")).unwrap();
    assert_eq!(
        record.lines().count(),
        2,
        "one line per distinct resolution: {record}"
    );
    assert_eq!(
        artifacts_beside(&root).len(),
        2,
        "the changed source is prepared once"
    );

    let unknown = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["matches", "--patterns"])
        .arg(&patterns)
        .args(["--corpus", "birds"])
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        stderr.contains("birds") && stderr.contains(&store.display().to_string()),
        "{stderr}"
    );
}

#[test]
fn pruning_a_named_corpus_keeps_the_artifact_its_recorded_options_select() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    let build = || {
        let output = lingrep()
            .env("LINGREP_CORPUS_HOME", &store)
            .args(["corpus", "build", "--name", "animals"])
            .arg("--md-recover-conversion-artifacts")
            .arg("--dict-path")
            .arg(dictionary.path())
            .arg(&root)
            .output()
            .unwrap();
        assert_success(&output);
    };
    build();
    let superseded = artifacts_beside(&root);
    fs::write(&root, "猫。\n犬。\n").unwrap();
    build();
    let current = artifacts_beside(&root)
        .into_iter()
        .filter(|path| !superseded.contains(path))
        .collect::<Vec<_>>();
    assert_eq!(current.len(), 1);

    let prune = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["corpus", "prune", "--name", "animals"])
        .args(["--include-all-superseded", "--execute"])
        .output()
        .unwrap();
    assert_success(&prune);
    assert_eq!(artifacts_beside(&root), current);
}

#[test]
fn a_corpus_name_may_be_written_in_japanese() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    let build = lingrep()
        .env("LINGREP_CORPUS_HOME", &store)
        .args(["corpus", "build", "--name", "動物コーパス", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    // ハ followed by U+309A is the decomposed spelling of パ.
    for name in ["動物コーパス", "動物コーハ\u{309a}ス"] {
        let query = lingrep()
            .env("LINGREP_CORPUS_HOME", &store)
            .args([
                "matches",
                "--json",
                "--pattern",
                "[text=猫].",
                "--corpus",
                name,
            ])
            .output()
            .unwrap();
        assert_success(&query);
        assert!(String::from_utf8_lossy(&query.stdout).contains("\"type\":\"match\""));
    }
}

#[test]
fn a_named_corpus_keeps_its_analyzer_options_and_is_read_by_table() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n犬。\n").unwrap();
    let patterns = directory.path().join("patterns.lx");
    fs::write(&patterns, "pattern animal := [text in {猫, 犬}].\n").unwrap();
    let ling = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store);
        command
    };
    let build = ling()
        .args([
            "corpus",
            "build",
            "--name",
            "animals",
            "--normalization",
            "nfc",
        ])
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    let published = artifacts_beside(&root);
    assert_eq!(published.len(), 1);

    let table = directory.path().join("counts.lingtable");
    let summarize = ling()
        .args(["summarize", "--corpus", "animals", "--patterns"])
        .arg(&patterns)
        .arg("--write-table")
        .arg(&table)
        .output()
        .unwrap();
    assert_success(&summarize);
    assert_eq!(
        artifacts_beside(&root),
        published,
        "the name selects the artifact built with the recorded normalization"
    );

    let read = ling()
        .args(["table", "--corpus", "animals", "--patterns"])
        .arg(&patterns)
        .arg(&table)
        .output()
        .unwrap();
    assert_success(&read);
}

#[test]
fn a_name_without_its_source_reads_the_recorded_artifact() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    let ling = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store);
        command
    };
    let build = ling()
        .args(["corpus", "build", "--name", "animals", "--dict-path"])
        .arg(dictionary.path())
        .arg(&root)
        .output()
        .unwrap();
    assert_success(&build);
    let artifact = artifacts_beside(&root).remove(0);
    let named = ling()
        .args(["corpus", "name", "pets"])
        .arg(&artifact)
        .output()
        .unwrap();
    assert_success(&named);
    fs::remove_file(&root).unwrap();

    for name in ["animals", "pets"] {
        let query = ling()
            .args([
                "matches",
                "--json",
                "--pattern",
                "[text=猫].",
                "--corpus",
                name,
            ])
            .output()
            .unwrap();
        assert_success(&query);
        assert!(String::from_utf8_lossy(&query.stdout).contains("\"type\":\"match\""));
    }

    fs::remove_dir_all(&artifact).unwrap();
    let unreadable = ling()
        .args(["matches", "--pattern", "[text=猫].", "--corpus", "animals"])
        .output()
        .unwrap();
    assert!(!unreadable.status.success());
    let stderr = String::from_utf8_lossy(&unreadable.stderr);
    assert!(
        stderr.contains("ling corpus build --name=animals") && stderr.contains("corpus.md"),
        "{stderr}"
    );
}

fn ling_in(store: &std::path::Path) -> assert_cmd::Command {
    let mut command = lingrep();
    command.env("LINGREP_CORPUS_HOME", store);
    command
}

fn build_new(
    store: &std::path::Path,
    dictionary: &MiniDictionary,
    root: &std::path::Path,
    arguments: &[&str],
) -> std::path::PathBuf {
    let before = artifacts_beside(root);
    let output = ling_in(store)
        .args(["corpus", "build"])
        .args(arguments)
        .arg("--dict-path")
        .arg(dictionary.path())
        .arg(root)
        .output()
        .unwrap();
    assert_success(&output);
    let mut added = artifacts_beside(root)
        .into_iter()
        .filter(|path| !before.contains(path))
        .collect::<Vec<_>>();
    assert_eq!(added.len(), 1, "{arguments:?} adds one artifact");
    added.remove(0)
}

fn prune_plan(
    store: &std::path::Path,
    arguments: &[&std::ffi::OsStr],
) -> (Vec<(String, String, String)>, Vec<String>) {
    let output = ling_in(store)
        .args(["--json", "corpus", "prune", "--include-all-superseded"])
        .args(arguments)
        .output()
        .unwrap();
    assert_success(&output);
    let records = crate::support::parse_jsonl(&output.stdout);
    let of_type = |kind: &str| {
        records
            .iter()
            .filter(|record| record["type"] == kind)
            .map(|record| record["data"].clone())
            .collect::<Vec<_>>()
    };
    let kept = of_type("kept")
        .iter()
        .map(|kept| {
            (
                kept["path"].as_str().unwrap().to_owned(),
                kept["reason"].as_str().unwrap().to_owned(),
                kept["message"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let removed = of_type("removal")
        .iter()
        .map(|removal| removal["path"].as_str().unwrap().to_owned())
        .collect();
    (kept, removed)
}

#[test]
fn pruning_keeps_every_artifact_a_corpus_name_stands_for() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let source = directory.path().join("source");
    fs::create_dir(&source).unwrap();
    let root = source.join("corpus.md");
    fs::write(&root, "猫。\n犬。\n").unwrap();
    let labels = directory.path().join("labels.tsv");
    fs::write(&labels, "0\t0\t1\tcat\n").unwrap();
    let labelled = format!("sense.x={}", labels.display());

    let plain = build_new(&store, &dictionary, &root, &["--name", "plain"]);
    let lab = build_new(
        &store,
        &dictionary,
        &root,
        &["--name", "lab", "--token-labels", &labelled],
    );
    let nfc = build_new(
        &store,
        &dictionary,
        &root,
        &["--name", "nfc", "--normalization", "nfc"],
    );
    let unnamed = build_new(
        &store,
        &dictionary,
        &root,
        &["--md-recover-conversion-artifacts"],
    );
    let path = |artifact: &std::path::Path| artifact.display().to_string();
    let named = |artifact: &std::path::Path, name: &str| {
        (
            path(artifact),
            "named".to_owned(),
            format!("corpus name '{name}' stands for it"),
        )
    };

    assert_eq!(
        prune_plan(&store, &["--name".as_ref(), "lab".as_ref()]),
        (
            sorted(vec![named(&nfc, "nfc"), named(&plain, "plain")]),
            vec![path(&unnamed)]
        ),
        "the name's own artifact is current and the other names' are kept"
    );
    let by_source = (
        sorted(vec![named(&lab, "lab"), named(&nfc, "nfc")]),
        vec![path(&unnamed)],
    );
    let dict = ["--dict-path".as_ref(), dictionary.path().as_os_str()];
    assert_eq!(
        prune_plan(
            &store,
            &[&dict[..], &["--source".as_ref(), root.as_os_str()]].concat()
        ),
        by_source
    );
    assert_eq!(
        prune_plan(&store, &[&dict[..], &[source.as_os_str()]].concat()),
        by_source
    );

    let execute = ling_in(&store)
        .args(["corpus", "prune", "--name", "lab"])
        .args(["--include-all-superseded", "--execute"])
        .output()
        .unwrap();
    assert_success(&execute);
    assert_eq!(artifacts_beside(&root), sorted(vec![plain, lab, nfc]));
}

fn sorted<T: Ord>(mut items: Vec<T>) -> Vec<T> {
    items.sort();
    items
}

fn cat_matches(store: &std::path::Path, corpus: &str) -> Result<Vec<String>, String> {
    let output = ling_in(store)
        .args([
            "matches",
            "--json",
            "--pattern",
            "[text=猫].",
            "--corpus",
            corpus,
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        return Err(crate::support::parse_jsonl(&output.stderr)
            .iter()
            .map(|diagnostic| {
                let data = &diagnostic["data"];
                format!(
                    "{}: {}",
                    data["code"].as_str().unwrap_or_default(),
                    data["message"].as_str().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"));
    }
    Ok(String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| line.contains("\"type\":\"match\""))
        .map(str::to_owned)
        .collect())
}

#[test]
fn an_unfinished_record_line_is_ignored_and_a_damaged_one_is_named() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    build_new(&store, &dictionary, &root, &["--name", "animals"]);
    let record = store.join("animals.jsonl");
    let fragment = r#"{"schema":"lingrep.corpus-res"#;
    fs::OpenOptions::new()
        .append(true)
        .open(&record)
        .and_then(|mut file| std::io::Write::write_all(&mut file, fragment.as_bytes()))
        .unwrap();
    assert_eq!(cat_matches(&store, "animals").unwrap().len(), 1);

    fs::write(&root, "猫。\n猫。\n").unwrap();
    build_new(&store, &dictionary, &root, &["--name", "animals"]);
    assert_eq!(cat_matches(&store, "animals").unwrap().len(), 2);
    let text = fs::read_to_string(&record).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");

    fs::write(&record, format!("{text}{fragment}\n")).unwrap();
    assert_eq!(
        cat_matches(&store, "animals").unwrap_err(),
        format!(
            "corpus: {}:3: EOF while parsing a string at line 1 column 29; \
             delete that line to use the name again",
            record.display()
        )
    );
}

#[test]
fn concurrent_registration_records_one_resolution() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    let artifact = build_new(&store, &dictionary, &root, &[]);
    let children = (0..12)
        .map(|_| {
            let mut command = crate::support::lingrep_std();
            command
                .env("LINGREP_CORPUS_HOME", &store)
                .args(["corpus", "name", "animals"])
                .arg(&artifact)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect::<Vec<_>>();
    for child in children {
        assert_success(&child.wait_with_output().unwrap());
    }
    let text = fs::read_to_string(store.join("animals.jsonl")).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert_eq!(cat_matches(&store, "animals").unwrap().len(), 1);
}

#[test]
fn an_analysis_prefix_must_select_one_recorded_analysis() {
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    fs::create_dir(&store).unwrap();
    let line = |schema: &str, analysis: &str| {
        serde_json::json!({
            "schema": schema,
            "at_unix_seconds": 0,
            "definition": null,
            "analysis": analysis,
            "artifact": directory.path().join(format!("{analysis}.lingcorpus")),
        })
        .to_string()
            + "\n"
    };
    let schema = "lingrep.corpus-resolution/v1";
    let (first, second) = (
        format!("ab12{}", "0".repeat(60)),
        format!("ab34{}", "0".repeat(60)),
    );
    fs::write(
        store.join("pair.jsonl"),
        line(schema, &first) + &line(schema, &second),
    )
    .unwrap();
    let future = store.join("future.jsonl");
    fs::write(&future, line("lingrep.corpus-resolution/v2", &first)).unwrap();

    assert_eq!(
        cat_matches(&store, "pair@ab").unwrap_err(),
        "corpus: 'ab' begins more than one analysis identity of corpus 'pair'; \
         write more digits"
    );
    assert_eq!(
        cat_matches(&store, "pair@cd").unwrap_err(),
        "corpus: corpus 'pair' has never resolved to an analysis beginning cd"
    );
    let missing = cat_matches(&store, "pair@ab3").unwrap_err();
    assert!(
        missing.starts_with(&format!(
            "corpus: corpus 'pair' resolved to analysis {second} at {}, which cannot be read: ",
            directory
                .path()
                .join(format!("{second}.lingcorpus"))
                .display()
        )),
        "{missing}"
    );
    assert_eq!(
        cat_matches(&store, "future").unwrap_err(),
        format!(
            "corpus: {}:1: unsupported record schema 'lingrep.corpus-resolution/v2'; \
             this release reads {schema}",
            future.display()
        )
    );
}

#[test]
fn an_invalid_corpus_name_is_rejected_before_building() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    let long = "a".repeat(65);
    for name in ["a.b", "-x", "_x", long.as_str()] {
        let output = ling_in(&store)
            .args(["corpus", "build", &format!("--name={name}"), "--dict-path"])
            .arg(dictionary.path())
            .arg(&root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{name}");
        assert!(artifacts_beside(&root).is_empty(), "{name}");
    }
    assert_eq!(
        cat_matches(&store, &long).unwrap_err(),
        format!(
            "invalid_invocation: Invalid arguments: a corpus name has at most 64 \
             characters; write a path as './{long}'"
        )
    );
}

#[test]
fn a_relative_corpus_home_is_ignored() {
    let directory = tempfile::tempdir().unwrap();
    let output = lingrep()
        .env("LINGREP_CORPUS_HOME", "relative")
        .env("XDG_DATA_HOME", "relative")
        .env("HOME", directory.path())
        .args(["matches", "--pattern", "[text=猫].", "--corpus", "birds"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "error[invalid_invocation]: Invalid arguments: 'birds' is not a corpus named \
             in {}. Run `ling corpus list` to see saved names, register one with \
             `ling corpus build --name birds ROOT`, or write a path as './birds'\n",
            directory
                .path()
                .join(".local/share/lingrep/corpora")
                .display()
        )
    );
}

#[test]
fn a_name_is_resolved_from_its_record_alone() {
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    let first = build_new(&store, &dictionary, &root, &["--name", "animals"]);
    let record = store.join("animals.jsonl");

    fs::write(&root, "猫。\n犬。\n").unwrap();
    let doctor = ling_in(&store)
        .args(["doctor", "--corpus", "animals"])
        .output()
        .unwrap();
    assert_success(&doctor);
    assert!(
        String::from_utf8_lossy(&doctor.stdout).contains(&first.display().to_string()),
        "{doctor:?}"
    );
    assert_eq!(
        artifacts_beside(&root),
        std::slice::from_ref(&first),
        "doctor builds nothing"
    );
    assert_eq!(fs::read_to_string(&record).unwrap().lines().count(), 1);

    let named = ling_in(&store)
        .args(["corpus", "name", "pets"])
        .arg(&first)
        .output()
        .unwrap();
    assert_success(&named);
    let analysis = first.to_str().unwrap().split(".a1.").nth(1).unwrap();
    let pinned = format!("animals@{}", analysis.chars().take(12).collect::<String>());
    let plan = |corpus: &str| {
        let output = ling_in(&store)
            .env_remove("LINGREP_DICTIONARY_PATH")
            .args([
                "matches",
                "--plan",
                "--pattern",
                "[text=猫].",
                "--corpus",
                corpus,
            ])
            .output()
            .unwrap();
        assert_success(&output);
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| line.starts_with("input: ") || line.starts_with("dictionary: "))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        plan("animals"),
        [
            "input: cached".to_owned(),
            format!("dictionary: {}", dictionary.path().display())
        ],
        "the recorded dictionary"
    );
    assert_eq!(plan(&pinned), ["input: prepared"]);
    assert_eq!(plan("pets"), ["input: prepared"]);
}

#[cfg(all(unix, feature = "web"))]
#[test]
fn serving_a_named_corpus_serves_its_artifact() {
    use std::io::BufRead as _;
    let dictionary = MiniDictionary::new();
    let directory = tempfile::tempdir().unwrap();
    let store = directory.path().join("store");
    let root = directory.path().join("corpus.md");
    fs::write(&root, "猫。\n").unwrap();
    build_new(&store, &dictionary, &root, &["--name", "animals"]);

    let mut child = crate::support::lingrep_std()
        .current_dir(directory.path())
        .env("LINGREP_CORPUS_HOME", &store)
        .env("BROWSER", "true")
        .args(["matches", "--serve=127.0.0.1:0", "--pattern", "[text=猫]."])
        .args(["--corpus", "animals"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut listening = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut listening)
        .unwrap();
    crate::support::signal_child(&child, libc::SIGINT).unwrap();
    let code = child.wait().unwrap().code();
    assert!(
        listening.starts_with("lingrep-web listening on http://127.0.0.1:"),
        "{listening:?}"
    );
    assert_eq!(code, Some(0));
}

#[test]
fn corpus_history_compares_recorded_revisions_and_reports_missing_artifacts() {
    use crate::support::parse_jsonl;

    let fixture = tempfile::tempdir().unwrap();
    let store = fixture.path().join("names");
    let source = fixture.path().join("book.txt");
    let dictionary = MiniDictionary::new();
    fs::write(&source, "猫。").unwrap();
    let command = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store);
        command
    };
    let mut paths = Vec::new();
    for (index, normalization) in ["none", "nfc", "nfc"].into_iter().enumerate() {
        let artifact = fixture.path().join(format!("revision-{index}.lingcorpus"));
        assert_success(
            &command()
                .args(["corpus", "build", "--dict-path"])
                .arg(dictionary.path())
                .args(["--normalization", normalization, "--output"])
                .arg(&artifact)
                .arg(&source)
                .output()
                .unwrap(),
        );
        assert_success(
            &command()
                .args(["corpus", "name", "books"])
                .arg(&artifact)
                .output()
                .unwrap(),
        );
        paths.push(artifact);
    }
    let history = |options: &[&str]| {
        let result = command()
            .args(["--json", "corpus", "history", "books"])
            .args(options)
            .output()
            .unwrap();
        assert_success(&result);
        parse_jsonl(&result.stdout)
    };
    let rows = history(&[]);
    assert_eq!(rows.len(), 3);
    let data = |index: usize| &rows[index]["data"];
    let before = data(0)["analysis"].as_str().unwrap();
    let after = data(1)["analysis"].as_str().unwrap();
    assert_ne!(before, after);
    assert_eq!(data(2)["analysis"], after);
    assert_eq!(data(2)["selector"], format!("books@{after}"));
    assert!(data(2)["at_unix_seconds"].as_u64().is_some());
    assert_eq!(data(2)["available"], true);
    let compare = || history(&["--compare", before.get(..12).unwrap(), after]);
    let compared = compare();
    assert_eq!(
        compared[0]["data"]["after"]["artifact"],
        paths[2].to_str().unwrap()
    );
    let fields =
        |records: &[serde_json::Value]| records[0]["data"]["fields"].as_array().unwrap().clone();
    let field_status = |records: &[serde_json::Value], field: &str| {
        fields(records)
            .into_iter()
            .find(|value| value["field"] == field)
            .unwrap()["comparison"]
            .clone()
    };
    assert_eq!(field_status(&compared, "analyzer"), "changed");
    for field in [
        "source_identity",
        "dictionary_blake3",
        "token_schema",
        "annotations",
    ] {
        assert_eq!(field_status(&compared, field), "same", "{field}");
    }

    fs::remove_dir_all(&paths[0]).unwrap();
    let unavailable = compare();
    assert_eq!(unavailable[0]["data"]["before"]["available"], false);
    assert_eq!(unavailable[0]["data"]["before"]["analysis"], before);
    assert_eq!(
        unavailable[0]["data"]["before"]["artifact"],
        paths[0].to_str().unwrap()
    );
    assert!(fields(&unavailable).iter().all(|field| {
        field["comparison"] == "unavailable"
            && field["before"].is_null()
            && !field["after"].is_null()
    }));
}

#[test]
fn metadata_values_emit_filters_with_matching_counts_and_bound_high_cardinality() {
    use crate::support::parse_jsonl;
    use serde_json::json;

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("source.jsonl");
    let artifact = fixture.path().join("source.lingcorpus");
    let store = fixture.path().join("names");
    let dictionary = MiniDictionary::new();
    let unusual = "a'b\\ & c";
    let mut records = vec![
        json!({"metadata":{"label":unusual},"sentences":[{"text":"猫","metadata":{"label":[unusual,unusual]}}]}),
        json!({"metadata":{"label":unusual},"sentences":["猫"]}),
        json!({"metadata":{"label":3},"sentences":[{"text":"猫","metadata":{"label":[false]}}]}),
        json!({"metadata":{"label":true},"sentences":["猫"]}),
        json!({"metadata":{"label":"3"},"sentences":["猫"]}),
        json!({"metadata":{"label":"a\"b"},"sentences":["猫"]}),
        json!({"metadata":{"label":null},"sentences":["猫"]}),
    ];
    records.extend(
        (0..64).map(|index| json!({"metadata":{"wide":format!("v{index:02}")},"sentences":["猫"]})),
    );
    fs::write(
        &root,
        records
            .iter()
            .map(serde_json::Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let command = || {
        let mut command = lingrep();
        command.env("LINGREP_CORPUS_HOME", &store);
        command
    };
    assert_success(
        &command()
            .args(["corpus", "build", "--dict-path"])
            .arg(dictionary.path())
            .arg("--output")
            .arg(&artifact)
            .arg(&root)
            .output()
            .unwrap(),
    );
    assert_success(
        &command()
            .args(["corpus", "name", "books"])
            .arg(&artifact)
            .output()
            .unwrap(),
    );
    let inspect = |field: &str| {
        let output = command()
            .args(["--json", "corpus", "inspect", "books", "--field", field])
            .output()
            .unwrap();
        assert_success(&output);
        parse_jsonl(&output.stdout).remove(0)["data"].clone()
    };
    for (field, missing, kind) in [
        ("@document.label", 64, false),
        ("@sentence.label", 69, true),
    ] {
        let report = inspect(field);
        assert_eq!(report["missing"], missing);
        let rows = report["values"].as_array().unwrap();
        assert_eq!(
            rows[0]["value"],
            if kind { json!(false) } else { json!(unusual) }
        );
        let first = rows.iter().find(|row| row["value"] == unusual).unwrap();
        assert_eq!(first["list_member"], kind);
        assert_eq!(first["example_ordinal"], 0);
        assert_eq!(first["count"], if kind { 1 } else { 2 });
        if !kind {
            let ambiguous: Vec<_> = rows
                .iter()
                .filter(|row| row["value"] == "3" || row["value"] == 3)
                .collect();
            assert_eq!(ambiguous.len(), 2);
            assert!(ambiguous.iter().all(|row| row["where_clause"].is_null()));
            assert!(
                rows.iter().find(|row| row["value"] == "a\"b").unwrap()["where_clause"].is_null()
            );
        }
        for row in rows {
            if let Some(clause) = row["where_clause"].as_str() {
                let result = command()
                    .args([
                        "--json",
                        "matches",
                        "--corpus",
                        "books",
                        "--pattern",
                        "[].",
                        "--where",
                        clause,
                    ])
                    .output()
                    .unwrap();
                assert_success(&result);
                let matches = parse_jsonl(&result.stdout)
                    .iter()
                    .filter(|event| event["type"] == "match")
                    .count();
                assert_eq!(row["count"], matches, "{clause}");
            }
        }
    }
    let wide = inspect("@document.wide");
    assert_eq!(wide["missing"], 7);
    assert_eq!(wide["truncated"], true);
    let rows = wide["values"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    assert_eq!(rows.first().unwrap()["value"], "v00");
    assert_eq!(rows.last().unwrap()["value"], "v49");
}
